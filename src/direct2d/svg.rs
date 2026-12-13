//! SVG documents hold inert markup. The drawing pass resolves fragment names
//! inside this document only, and emits the same commands as ordinary geometry.
use super::*;
mod attributes;
mod geometry;
mod glyph;
pub use glyph::SvgGlyphStyle;
mod paint;
pub(crate) mod pod;
mod scene;
mod tree;
pub(super) mod value;
use scene::Scene;
use std::{collections::HashMap, io::Read};

const MAX_BYTES: usize = 2 << 20;
const MAX_NODES: usize = 16_384;
const MAX_DEPTH: usize = 48;
const INVALID: Error = Error::INVALID_ARGUMENT;
const SVG: &str = "http://www.w3.org/2000/svg";
const XLINK: &str = "http://www.w3.org/1999/xlink";

#[derive(Default)]
struct Element {
    parent: Option<usize>,
    text: String,
    name: String,
    attrs: Vec<(String, String)>,
    children: Vec<usize>,
}

impl Element {
    fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.trim())
    }

    fn property(&self, name: &str) -> Option<&str> {
        self.attr("style")
            .and_then(|s| {
                attributes::declarations(s)
                    .rev()
                    .find(|(key, _)| *key == name)
                    .map(|(_, v)| v)
            })
            .or_else(|| self.attr(name))
    }
    fn weight(&self) -> usize {
        self.attrs
            .iter()
            .map(|(k, v)| k.len() + v.len() + 4)
            .sum::<usize>()
            + self.name.len() * 2
            + self.text.len()
            + 5
    }
}

pub struct SvgDocument {
    device: Device,
    viewport: Point,
    root: Option<usize>,
    elements: Vec<Element>,
    ids: HashMap<String, usize>,
    bytes: usize,
}

fn document_bytes(bytes: &[u8]) -> Result<std::borrow::Cow<'_, [u8]>> {
    if bytes.len() > MAX_BYTES {
        return Err(INVALID);
    }
    if !bytes.starts_with(&[0x1f, 0x8b]) {
        return Ok(bytes.into());
    }
    let mut result = Vec::new();
    let mut decoder = flate2::bufread::GzDecoder::new(bytes);
    (&mut decoder)
        .take(MAX_BYTES as u64 + 1)
        .read_to_end(&mut result)
        .map_err(|_| INVALID)?;
    if result.len() > MAX_BYTES || !decoder.into_inner().is_empty() {
        return Err(INVALID);
    }
    Ok(result.into())
}

impl Device {
    pub fn create_svg_document(&self, bytes: &[u8], viewport: Point) -> Result<SvgDocument> {
        self.parse_svg(bytes, viewport, false)
    }
    fn parse_svg(&self, bytes: &[u8], viewport: Point, fragment: bool) -> Result<SvgDocument> {
        let mut doc = SvgDocument {
            root: Some(0),
            device: self.clone(),
            viewport,
            elements: vec![],
            ids: HashMap::new(),
            bytes: 0,
        };
        doc.set_viewport_size(viewport)?;
        let bytes = document_bytes(bytes)?;
        let xml = std::str::from_utf8(&bytes).map_err(|_| INVALID)?;
        // Bound attribute/name comparisons before the XML parser resolves
        // namespace prefixes or checks individual tags for duplicates.
        if xml.split('<').any(|part| {
            part.split('>')
                .next()
                .unwrap_or_default()
                .matches('=')
                .take(129)
                .count()
                > 128
        }) {
            return Err(INVALID);
        }
        let tree = roxmltree::Document::parse_with_options(
            xml,
            roxmltree::ParsingOptions {
                allow_dtd: false,
                nodes_limit: MAX_NODES as u32,
                ..Default::default()
            },
        )
        .map_err(|_| INVALID)?;
        let root = tree.root_element();
        if (!fragment && root.tag_name().name() != "svg")
            || !tree::valid_tag(root.tag_name().name())
            || !matches!(root.tag_name().namespace(), Some(SVG) | None)
        {
            return Err(INVALID);
        }
        doc.append(root, None, 0)?;
        Ok(doc)
    }
}

fn valid_attribute(name: &str, value: &str) -> bool {
    !name.starts_with("on")
        && name != "xmlns"
        && name.len() <= 128
        && !name.is_empty()
        && name.as_bytes()[0].is_ascii_alphabetic()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        && (name != "href" || value.starts_with('#'))
        && (name != "style" || value.len() <= 4096)
        && xml_text(value)
}
fn xml_text(value: &str) -> bool {
    !value
        .chars()
        .any(|v| v.is_control() && !matches!(v, '\n' | '\r' | '\t'))
}

impl SvgDocument {
    fn add(&mut self, element: Element) -> Result<usize> {
        let bytes = self.bytes + element.weight();
        let index = self.elements.len();
        if index >= MAX_NODES || bytes > MAX_BYTES {
            return Err(INVALID);
        }
        self.bytes = bytes;
        self.elements.push(element);
        Ok(index)
    }
    fn append(
        &mut self,
        node: roxmltree::Node<'_, '_>,
        parent: Option<usize>,
        depth: usize,
    ) -> Result<usize> {
        if depth >= MAX_DEPTH || node.attributes().len() > 128 {
            return Err(INVALID);
        }
        let mut element = Element {
            name: node.tag_name().name().to_owned(),
            parent,
            ..Element::default()
        };
        for a in node.attributes() {
            let attribute = a.name();
            if !matches!(a.namespace(), None | Some(XLINK))
                || !valid_attribute(attribute, a.value())
            {
                continue;
            }
            if element.attr(attribute).is_some() {
                return Err(INVALID);
            }
            element.attrs.push((attribute.into(), a.value().into()));
        }
        let index = self.elements.len();
        if let Some(id) = element.attr("id")
            && self.ids.insert(id.to_owned(), index).is_some()
        {
            return Err(INVALID);
        }
        self.add(element)?;
        for child in node.children() {
            let child = if child.is_element()
                && matches!(child.tag_name().namespace(), None | Some(SVG))
                && tree::valid_tag(child.tag_name().name())
            {
                self.append(child, Some(index), depth + 1)?
            } else if child.is_text()
                && matches!(node.tag_name().name(), "title" | "desc" | "text" | "tspan")
            {
                if depth + 1 >= MAX_DEPTH {
                    return Err(INVALID);
                }
                self.add(Element {
                    text: child.text().unwrap_or_default().into(),
                    parent: Some(index),
                    ..Element::default()
                })?
            } else {
                continue;
            };
            self.elements[index].children.push(child);
        }
        Ok(index)
    }

    pub fn device(&self) -> &Device {
        &self.device
    }
    pub fn presentation_attribute(&self, index: usize, name: &str) -> Option<&str> {
        self.elements.get(index)?.property(name)
    }
    pub fn viewport_size(&self) -> Point {
        self.viewport
    }
    pub fn set_viewport_size(&mut self, viewport: Point) -> Result<()> {
        if !viewport.into_iter().all(|v| v.is_finite() && v >= 0.) {
            return Err(INVALID);
        }
        self.viewport = viewport;
        Ok(())
    }
    pub fn find_element_by_id(&self, id: &str) -> Option<usize> {
        self.ids.get(id).copied()
    }
    pub fn attribute(&self, index: usize, name: &str) -> Option<&str> {
        self.elements.get(index)?.attr(name)
    }
    pub fn set_attribute(&mut self, index: usize, name: &str, value: &str) -> Result<()> {
        if value.len() > MAX_BYTES || !valid_attribute(name, value) {
            return Err(INVALID);
        }
        let attached = self.attached(index);
        let element = self.elements.get_mut(index).ok_or(INVALID)?;
        if element.name.is_empty() {
            return Err(INVALID);
        }
        let pos = element.attrs.iter().position(|(n, _)| n == name);
        let bytes = self.bytes + value.len() + name.len() + 4
            - pos.map_or(0, |i| name.len() + element.attrs[i].1.len() + 4);
        if bytes > MAX_BYTES || (pos.is_none() && element.attrs.len() >= 128) {
            return Err(INVALID);
        }
        if name == "id" && attached {
            if self
                .ids
                .get(value.trim())
                .is_some_and(|&existing| existing != index)
            {
                return Err(INVALID);
            }
            if let Some(old) = element.attr("id") {
                self.ids.remove(old);
            }
            self.ids.insert(value.trim().to_owned(), index);
        }
        if let Some(i) = pos {
            element.attrs[i].1 = value.into()
        } else {
            element.attrs.push((name.into(), value.into()))
        }
        self.bytes = bytes;
        Ok(())
    }
    pub fn serialize(&self) -> String {
        self.root
            .and_then(|i| self.serialize_subtree(i).ok())
            .unwrap_or_default()
    }
    pub fn serialize_subtree(&self, index: usize) -> Result<String> {
        self.elements.get(index).ok_or(INVALID)?;
        let mut xml = String::new();
        self.serialize_element(&mut xml, index, true);
        Ok(xml)
    }
    fn serialize_element(&self, output: &mut String, index: usize, root: bool) {
        let element = &self.elements[index];
        if element.name.is_empty() {
            escape(output, &element.text);
            return;
        }
        output.push('<');
        output.push_str(&element.name);
        if root {
            output.push_str(" xmlns=\"http://www.w3.org/2000/svg\"")
        }
        for (name, value) in &element.attrs {
            output.push(' ');
            output.push_str(name);
            output.push_str("=\"");
            escape(output, value);
            output.push('"');
        }
        if element.children.is_empty() {
            output.push_str("/>");
            return;
        }
        output.push('>');
        for &child in &element.children {
            self.serialize_element(output, child, false);
        }
        output.push_str("</");
        output.push_str(&element.name);
        output.push('>');
    }
}

fn escape(output: &mut String, value: &str) {
    for c in value.chars() {
        match c {
            '<' => output.push_str("&lt;"),
            '>' => output.push_str("&gt;"),
            '&' => output.push_str("&amp;"),
            '"' => output.push_str("&quot;"),
            _ => output.push(c),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn documents_bound_xml_and_gzip_and_serialize_only_inert_attributes() {
        let (_, device, _) = super::super::tests::setup();
        let parse = |xml: &[u8]| device.create_svg_document(xml, [80., 60.]);
        let xml=br##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink">
            <g id="group"><rect id="part" width="1" fill="red" style="fill: blue" onclick="ignored"/></g>
            <use xlink:href="#part"/><script>ignored</script><image href="http://invalid.example"/>
        </svg>"##;
        let mut doc = parse(xml).unwrap();
        let part = doc.find_element_by_id("part").unwrap();
        assert_eq!(doc.presentation_attribute(part, "fill"), Some("blue"));
        assert_eq!(doc.set_attribute(part, "id", "group"), Err(INVALID));
        assert_eq!(doc.find_element_by_id("part"), Some(part));
        doc.set_attribute(part, "id", "renamed").unwrap();
        doc.set_attribute(part, "label", "a<&\"").unwrap();
        assert!(doc.find_element_by_id("part").is_none());
        let serialized = doc.serialize();
        assert!(!serialized.contains("invalid.example") && !serialized.contains("ignored"));
        assert!(serialized.contains("href=\"#part\""));
        let repeated = parse(serialized.as_bytes()).unwrap();
        assert_eq!(repeated.attribute(part, "label"), Some("a<&\""));
        assert_eq!(serialized, repeated.serialize());
        for bad in [
            "<!DOCTYPE svg [<!ENTITY x 'hello'>]><svg>&x;</svg>".to_string(),
            format!(
                "<svg>{}{}</svg>",
                "<g>".repeat(MAX_DEPTH),
                "</g>".repeat(MAX_DEPTH)
            ),
            format!("<svg>{}</svg>", "<g/>".repeat(MAX_NODES)),
            "<svg xmlns='urn:other'/>".to_string(),
            "<svg><g>".to_string(),
        ] {
            assert!(parse(bad.as_bytes()).is_err());
        }
        let gzip = |bytes: &[u8]| {
            let mut encoder =
                flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
            encoder.write_all(bytes).unwrap();
            encoder.finish().unwrap()
        };
        let mut encoded = gzip(xml);
        assert!(parse(&encoded).is_ok());
        encoded.pop();
        assert!(parse(&encoded).is_err());
        assert!(parse(&gzip(&vec![b' '; MAX_BYTES + 1])).is_err());
    }
}
