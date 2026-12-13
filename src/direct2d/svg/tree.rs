//! Element indices remain valid across detach, reinsert and root replacement.
//! Only the current root's descendants are visible to id and <use> lookup.
use super::*;
use std::collections::HashSet;

pub(super) fn valid_tag(name: &str) -> bool {
    !matches!(
        name,
        "script" | "animate" | "set" | "foreignObject" | "style"
    ) && !name.starts_with("animate")
        && name.len() <= 128
        && name.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

fn accepts(parent: &str, child: &str) -> bool {
    match parent {
        "" => false,
        "title" | "desc" | "text" | "tspan" => child.is_empty(),
        _ if child.is_empty() => false,
        _ if matches!(child, "title" | "desc") => true,
        "linearGradient" | "radialGradient" => child == "stop",
        "g" | "svg" | "defs" | "clipPath" | "symbol" => child != "stop",
        _ => false,
    }
}

impl SvgDocument {
    pub(crate) const MAX_INPUT_BYTES: usize = MAX_BYTES;
    // Guest publication can fail after appending a new child or an entire
    // detached fragment. No pre-existing element can be part of that suffix.
    pub(crate) fn rollback_append(&mut self, index: usize) {
        debug_assert!(index > 0 && index < self.elements.len());
        self.detach(index);
        for el in self.elements.drain(index..) {
            self.bytes -= el.weight();
        }
    }
    pub fn root(&self) -> Option<usize> {
        self.root
    }
    pub fn parent(&self, index: usize) -> Option<usize> {
        self.elements.get(index)?.parent
    }
    pub fn children(&self, index: usize) -> Option<&[usize]> {
        Some(&self.elements.get(index)?.children)
    }
    pub fn tag_name(&self, index: usize) -> Option<&str> {
        Some(&self.elements.get(index)?.name)
    }
    pub fn text(&self, index: usize) -> Option<&str> {
        let element = self.elements.get(index)?;
        element.name.is_empty().then_some(&element.text)
    }
    pub fn set_text(&mut self, index: usize, text: &str) -> Result<()> {
        let old = self.text(index).ok_or(INVALID)?;
        let size = self.bytes - old.len() + text.len();
        if size > MAX_BYTES || !xml_text(text) {
            return Err(INVALID);
        }
        self.elements[index].text = text.into();
        self.bytes = size;
        Ok(())
    }
    fn ancestors(&self, index: usize) -> impl Iterator<Item = usize> + '_ {
        std::iter::successors(Some(index), |&i| self.parent(i))
    }
    pub fn attached(&self, index: usize) -> bool {
        self.ancestors(index).last() == self.root
    }
    fn check_subtree(&self, index: usize, depth: usize, ids: &mut HashSet<usize>) -> Result<()> {
        if depth >= MAX_DEPTH {
            return Err(INVALID);
        }
        let el = self.elements.get(index).ok_or(INVALID)?;
        if el.attr("id").is_some() {
            ids.insert(index);
        }
        for &child in &el.children {
            self.check_subtree(child, depth + 1, ids)?;
        }
        Ok(())
    }
    fn detach(&mut self, index: usize) {
        if let Some(old) = self.elements[index].parent.take() {
            self.elements[old].children.retain(|&i| i != index);
        } else if self.root == Some(index) {
            self.root = None;
        }
    }
    fn update_ids(&mut self, added: &HashSet<usize>, removed: &HashSet<usize>) -> Result<()> {
        let mut names = HashSet::new();
        for &i in added {
            let id = self.elements[i].attr("id").unwrap();
            if !names.insert(id)
                || self
                    .ids
                    .get(id)
                    .is_some_and(|&old| old != i && !removed.contains(&old))
            {
                return Err(INVALID);
            }
        }
        for &i in removed {
            let name = self.elements[i].attr("id").unwrap();
            if self.ids.get(name) == Some(&i) {
                self.ids.remove(name);
            }
        }
        for &i in added {
            self.ids
                .insert(self.elements[i].attr("id").unwrap().to_owned(), i);
        }
        Ok(())
    }
    pub fn set_root(&mut self, index: Option<usize>) -> Result<()> {
        if index == self.root {
            return Ok(());
        }
        let mut added = HashSet::new();
        if let Some(i) = index {
            if self.tag_name(i) != Some("svg") {
                return Err(INVALID);
            }
            self.check_subtree(i, 0, &mut added)?;
        }
        self.update_ids(&added, &self.ids.values().copied().collect())?;
        if let Some(i) = index {
            self.detach(i);
        }
        self.root = index;
        Ok(())
    }
    pub fn create_child(&mut self, parent: usize, tag: &str) -> Result<usize> {
        if !tag.is_empty() && !valid_tag(tag)
            || !accepts(self.tag_name(parent).ok_or(INVALID)?, tag)
            || self.ancestors(parent).count() >= MAX_DEPTH
        {
            return Err(INVALID);
        }
        let index = self.add(Element {
            name: tag.into(),
            parent: Some(parent),
            ..Element::default()
        })?;
        self.elements[parent].children.push(index);
        Ok(index)
    }

    pub fn insert_child_before(
        &mut self,
        parent: usize,
        child: usize,
        before: Option<usize>,
    ) -> Result<()> {
        self.move_child(parent, child, before, false)
    }
    pub fn replace_child(&mut self, parent: usize, child: usize, old: usize) -> Result<()> {
        self.move_child(parent, child, Some(old), true)
    }
    fn move_child(
        &mut self,
        parent: usize,
        child: usize,
        reference: Option<usize>,
        replace: bool,
    ) -> Result<()> {
        if !accepts(
            self.tag_name(parent).ok_or(INVALID)?,
            self.tag_name(child).ok_or(INVALID)?,
        ) || reference.is_some_and(|i| self.parent(i) != Some(parent))
            || self.ancestors(parent).any(|i| i == child)
        {
            return Err(INVALID);
        }
        if reference == Some(child) {
            return Ok(());
        }
        let mut moved = HashSet::new();
        self.check_subtree(child, self.ancestors(parent).count(), &mut moved)?;
        let mut removed = HashSet::new();
        if self.attached(parent) {
            if let Some(i) = reference.filter(|_| replace) {
                self.check_subtree(i, 0, &mut removed)?;
            }
            self.update_ids(&moved, &removed)?;
        } else if self.attached(child) {
            self.update_ids(&removed, &moved)?;
        }
        self.detach(child);
        self.elements[child].parent = Some(parent);
        if let Some(i) = reference {
            let siblings = &mut self.elements[parent].children;
            let pos = siblings.iter().position(|&n| n == i).unwrap();
            if replace {
                siblings[pos] = child;
                self.elements[i].parent = None;
            } else {
                siblings.insert(pos, child);
            }
        } else {
            self.elements[parent].children.push(child);
        }
        Ok(())
    }
    pub fn remove_child(&mut self, parent: usize, child: usize) -> Result<()> {
        if self.parent(child) != Some(parent) {
            return Err(INVALID);
        }
        if self.attached(parent) {
            let mut removed = HashSet::new();
            self.check_subtree(child, 0, &mut removed)?;
            self.update_ids(&HashSet::new(), &removed)?;
        }
        self.detach(child);
        Ok(())
    }

    pub fn deserialize(&mut self, bytes: &[u8]) -> Result<usize> {
        let fragment = self.device.parse_svg(bytes, self.viewport, true)?;
        let offset = self.elements.len();
        if offset + fragment.elements.len() > MAX_NODES || self.bytes + fragment.bytes > MAX_BYTES {
            return Err(INVALID);
        }
        self.bytes += fragment.bytes;
        self.elements
            .extend(fragment.elements.into_iter().map(|mut el| {
                el.parent = el.parent.map(|p| p + offset);
                for child in &mut el.children {
                    *child += offset;
                }
                el
            }));
        Ok(offset)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ids_and_element_handles_follow_live_subtrees_and_reject_cycles_atomically() {
        let (_, device, _) = crate::direct2d::tests::setup();
        let mut doc = device
            .create_svg_document(
                br#"<svg><g id="group"><rect id="r"/></g><g id="end"/></svg>"#,
                [8., 8.],
            )
            .unwrap();
        let root = doc.root().unwrap();
        let group = doc.find_element_by_id("group").unwrap();
        let r = doc.find_element_by_id("r").unwrap();
        let end = doc.find_element_by_id("end").unwrap();
        doc.insert_child_before(root, end, Some(group)).unwrap();
        assert_eq!(doc.children(root).unwrap(), [end, group]);
        let before = doc.serialize();
        assert_eq!(doc.insert_child_before(group, root, None), Err(INVALID));
        assert_eq!(doc.insert_child_before(root, end, Some(r)), Err(INVALID));
        assert_eq!(doc.set_root(Some(group)), Err(INVALID));
        assert_eq!(doc.deserialize(b"<script/>"), Err(INVALID));
        assert_eq!(doc.deserialize(b"<g>"), Err(INVALID));
        assert_eq!(doc.serialize(), before);
        let replacement = doc.deserialize(br#"<g id="r"/>"#).unwrap();
        assert!(!doc.attached(replacement));
        assert_eq!(
            doc.insert_child_before(root, replacement, None),
            Err(INVALID)
        );
        assert_eq!(doc.find_element_by_id("r"), Some(r));
        doc.replace_child(root, replacement, group).unwrap();
        assert_eq!(doc.parent(r), Some(group));
        assert!(!doc.attached(r));
        assert_eq!(doc.find_element_by_id("r"), Some(replacement));
        doc.remove_child(root, replacement).unwrap();
        doc.insert_child_before(end, group, None).unwrap();
        assert_eq!(doc.find_element_by_id("r"), Some(r));
        doc.replace_child(end, r, group).unwrap();
        assert!(doc.children(group).unwrap().is_empty());
        assert_eq!(doc.find_element_by_id("r"), Some(r));
        assert_eq!(doc.find_element_by_id("group"), None);
        assert!(doc.commands(None, None, &[]).is_ok());
    }
    #[test]
    fn root_replacement_preserves_escaped_text_and_enforces_combined_depth() {
        let (_, device, _) = crate::direct2d::tests::setup();
        let mut doc = device.create_svg_document(b"<svg/>", [8., 8.]).unwrap();
        let root = doc.root().unwrap();
        let svg = doc.create_child(root, "svg").unwrap();
        let title = doc.create_child(svg, "title").unwrap();
        let text = doc.create_child(title, "").unwrap();
        assert_eq!(doc.create_child(text, "g"), Err(INVALID));
        assert_eq!(doc.set_text(text, "\0"), Err(INVALID));
        assert_eq!(doc.set_attribute(text, "foo", "bar"), Err(INVALID));
        doc.set_text(text, "A < B & 🎨").unwrap();
        doc.set_root(Some(svg)).unwrap();
        assert_eq!(doc.parent(svg), None);
        assert!(!doc.attached(root));
        let xml = doc.serialize();
        assert!(xml.contains("<title>A &lt; B &amp; 🎨</title>"));
        let copy = doc.deserialize(xml.as_bytes()).unwrap();
        assert_eq!(doc.serialize_subtree(copy).unwrap(), xml);
        doc.set_root(None).unwrap();
        assert!(doc.serialize().is_empty());
        assert!(doc.commands(None, None, &[]).is_ok());
        doc.set_root(Some(root)).unwrap();
        let mut p = root;
        for _ in 1..MAX_DEPTH {
            p = doc.create_child(p, "g").unwrap();
        }
        assert_eq!(doc.create_child(p, "g"), Err(INVALID));
        assert_eq!(doc.insert_child_before(p, copy, None), Err(INVALID));
        assert!(doc.children(p).unwrap().is_empty());
    }
}
