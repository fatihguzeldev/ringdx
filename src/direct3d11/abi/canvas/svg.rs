//! Host-owned streams cross the guest boundary once per operation. A document
//! owns the tree and identity tokens. Guest element views pin the document.
mod arrays;
mod attribute;
mod pod;
use super::*;
pub(in super::super) use attribute::Attribute;
use std::collections::HashMap;

pub(in super::super) struct Document {
    pub(super) factory: Rc<Canvas>,
    tree: RefCell<d2::SvgDocument>,
    tokens: RefCell<HashMap<usize, Rc<()>>>,
    attributes: RefCell<HashMap<(usize, String), Rc<Attribute>>>,
}

impl Document {
    pub(super) fn device(&self) -> Option<crate::dxgi::Device> {
        Some(self.tree.try_borrow().ok()?.device().dxgi_device().clone())
    }

    fn element(self: &Rc<Self>, index: usize) -> Object {
        let token = self.tokens.borrow_mut().entry(index).or_default().clone();
        Object::Canvas(Rc::new(Canvas::SvgElement(self.clone(), index, token)))
    }
}
fn read_stream(host: &mut impl Host, stream: u64) -> Result<Vec<u8>> {
    if stream == 0 {
        return Err(POINTER);
    }
    host.d2d_svg_streams()
        .ok_or(NOT_IMPLEMENTED)?
        .read_svg(stream, d2::SvgDocument::MAX_INPUT_BYTES)
}
impl Process {
    pub(super) fn svg_context_call(
        &mut self,
        host: &mut impl Host,
        target: &mut drawing::Target,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<u64> {
        let ctx = &mut target.context;
        if slot == 116 {
            let doc = self.canvas_value(host, a[0], I::D2dSvgDocument)?;
            let Canvas::SvgDocument(doc) = doc.as_ref() else {
                return Err(NO_INTERFACE);
            };
            ctx.draw_svg_document(&*doc.tree.try_borrow().map_err(|_| Error::INVALID_CALL)?);
            return Ok(0);
        }
        memory::validate_output(host, a[2], memory::pointer_bytes(host))?;
        let bytes;
        let xml: &[u8] = if a[0] == 0 {
            b"<svg/>"
        } else {
            bytes = read_stream(host, a[0])?;
            &bytes
        };
        let tree = ctx.device().create_svg_document(xml, point(a[1]))?;
        self.canvas_output(
            host,
            a[2],
            Canvas::SvgDocument(Rc::new(Document {
                factory: target.device.factory()?.clone(),
                tree: RefCell::new(tree),
                tokens: RefCell::default(),
                attributes: RefCell::default(),
            })),
        )
    }
    fn svg_node(&self, host: &impl Host, doc: &Rc<Document>, address: u64) -> Result<usize> {
        let el = self.canvas_value(host, address, I::D2dSvgElement)?;
        let Canvas::SvgElement(owner, index, _) = el.as_ref() else {
            return Err(NO_INTERFACE);
        };
        if !Rc::ptr_eq(owner, doc) {
            return Err(d2::Error::WRONG_RESOURCE_DOMAIN.into());
        }
        Ok(*index)
    }
    fn svg_node_out(
        &mut self,
        host: &mut impl Host,
        doc: &Rc<Document>,
        index: Option<usize>,
        out: u64,
    ) -> Result<u64> {
        self.output_optional(host, out, index.map(|i| doc.element(i)), I::D2dSvgElement)
    }
    fn svg_append(
        &mut self,
        host: &mut impl Host,
        doc: &Rc<Document>,
        out: u64,
        append: impl FnOnce(&mut d2::SvgDocument) -> d2::Result<usize>,
    ) -> Result<u64> {
        memory::validate_output(host, out, memory::pointer_bytes(host))?;
        let mut tree = doc.tree.try_borrow_mut().map_err(|_| Error::INVALID_CALL)?;
        let index = append(&mut tree)?;
        let result = self.svg_node_out(host, doc, Some(index), out);
        if result.is_err() {
            tree.rollback_append(index);
            doc.tokens.borrow_mut().remove(&index);
        }
        result
    }
    pub(super) fn svg_document_call(
        &mut self,
        host: &mut impl Host,
        doc: &Rc<Document>,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<u64> {
        match slot {
            3 => return self.canvas_reference(host, a[0], &doc.factory),
            4 => doc.tree.borrow_mut().set_viewport_size(point(a[0]))?,
            11..=14 => return self.svg_create_attribute(host, doc, slot, a),
            5 => {
                return drawing::structure(
                    host,
                    a[0],
                    doc.tree.borrow().viewport_size().map(f32::to_bits),
                );
            }
            6 => {
                let root = (a[0] != 0)
                    .then(|| self.svg_node(host, doc, a[0]))
                    .transpose()?;
                doc.tree.borrow_mut().set_root(root)?;
            }
            7 => return self.svg_node_out(host, doc, doc.tree.borrow().root(), a[0]),
            8 => {
                let id = fonts::name(host, a[0])?;
                let found = doc.tree.borrow().find_element_by_id(&id);
                return self.svg_node_out(host, doc, found, a[1]);
            }
            9 => {
                if a[0] == 0 {
                    return Err(POINTER);
                }
                let xml = if a[1] == 0 {
                    doc.tree.borrow().serialize()
                } else {
                    let index = self.svg_node(host, doc, a[1])?;
                    doc.tree.borrow().serialize_subtree(index)?
                };
                host.d2d_svg_streams()
                    .ok_or(NOT_IMPLEMENTED)?
                    .write_svg(a[0], xml.as_bytes())?;
            }
            10 => {
                memory::validate_output(host, a[1], memory::pointer_bytes(host))?;
                let bytes = read_stream(host, a[0])?;
                return self.svg_append(host, doc, a[1], |tree| tree.deserialize(&bytes));
            }
            _ => return Err(NOT_IMPLEMENTED),
        }
        Ok(0)
    }
    pub(super) fn svg_element_call(
        &mut self,
        host: &mut impl Host,
        doc: &Rc<Document>,
        i: usize,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<u64> {
        match slot {
            3 => return self.canvas_reference(host, a[0], &doc.factory),
            4 => {
                let owner = doc
                    .tree
                    .borrow()
                    .attached(i)
                    .then(|| Object::Canvas(Rc::new(Canvas::SvgDocument(doc.clone()))));
                return self.output_optional(host, a[0], owner, I::D2dSvgDocument);
            }
            5 | 6 | 25 | 26 => {
                let tree = doc.tree.borrow();
                let s = if slot <= 6 {
                    tree.tag_name(i)
                } else {
                    tree.text(i)
                }
                .ok_or(Error::INVALID_ARGUMENT)?;
                return if slot == 6 || slot == 26 {
                    Ok(s.encode_utf16().count() as u64)
                } else {
                    fonts::string(host, a[0], a.u32(1), s)
                };
            }
            7 => return Ok(doc.tree.borrow().text(i).is_some().into()),
            8..=13 => {
                let tree = doc.tree.borrow();
                let siblings = tree.children(i).ok_or(Error::INVALID_ARGUMENT)?;
                let node = match slot {
                    8 => tree.parent(i),
                    9 => return Ok((!siblings.is_empty()).into()),
                    10 => siblings.first().copied(),
                    11 => siblings.last().copied(),
                    _ => {
                        let child = self.svg_node(host, doc, a[0])?;
                        let pos = siblings
                            .iter()
                            .position(|&c| c == child)
                            .ok_or(Error::INVALID_ARGUMENT)?;
                        siblings
                            .get(if slot == 12 {
                                pos.wrapping_sub(1)
                            } else {
                                pos + 1
                            })
                            .copied()
                    }
                };
                return self.svg_node_out(host, doc, node, a[usize::from(slot >= 12)]);
            }
            14..=17 => {
                let child = self.svg_node(host, doc, a[0])?;
                match slot {
                    14 | 15 => {
                        let before = (slot == 14 && a[1] != 0)
                            .then(|| self.svg_node(host, doc, a[1]))
                            .transpose()?;
                        doc.tree
                            .borrow_mut()
                            .insert_child_before(i, child, before)?;
                    }
                    16 => {
                        let old = self.svg_node(host, doc, a[1])?;
                        doc.tree.borrow_mut().replace_child(i, child, old)?;
                    }
                    _ => doc.tree.borrow_mut().remove_child(i, child)?,
                }
            }
            18 => {
                let tag = fonts::name(host, a[0])?;
                return self.svg_append(host, doc, a[1], |tree| tree.create_child(i, &tag));
            }
            24 => {
                let s = String::from_utf16(&layout::utf16(host, a[0], a.u32(1))?)
                    .map_err(|_| Error::INVALID_ARGUMENT)?;
                doc.tree.borrow_mut().set_text(i, &s)?;
            }
            _ => return self.svg_property_call(host, doc, i, slot, a),
        }
        Ok(0)
    }
}

fn property_name(host: &impl Host, address: u64) -> Result<String> {
    let name = fonts::name(host, address)?;
    Ok(if name == "xlink:href" {
        "href".into()
    } else {
        name
    })
}

impl Process {
    fn svg_property_call(
        &mut self,
        host: &mut impl Host,
        doc: &Rc<Document>,
        i: usize,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<u64> {
        match slot {
            19 => {
                let name = property_name(host, a[0])?;
                let tree = doc.tree.borrow();
                let prop = tree.presentation_attribute(i, &name);
                if a[1] != 0 {
                    memory::bytes(
                        host,
                        a[1],
                        &u32::from(prop == Some("inherit")).to_le_bytes(),
                    )?;
                }
                Ok(prop.is_some().into())
            }
            20..=22 => {
                let tree = doc.tree.borrow();
                let attrs = tree.specified_attributes(i)?;
                if slot == 20 {
                    return Ok(attrs.len() as u64);
                }
                let &(name, value) = attrs
                    .get(a.u32(0) as usize)
                    .ok_or(Error::INVALID_ARGUMENT)?;
                let (bytes, inherited) = if slot == 21 {
                    (fonts::string_bytes(a.u32(2), name)?, a[3])
                } else {
                    (
                        (name.encode_utf16().count() as u32).to_le_bytes().to_vec(),
                        a[2],
                    )
                };
                if inherited != 0 {
                    analysis::publish(
                        host,
                        [
                            (a[1], &bytes),
                            (inherited, &u32::from(value == "inherit").to_le_bytes()),
                        ],
                    )
                } else {
                    memory::bytes(host, a[1], &bytes)
                }
            }
            23 => {
                let name = property_name(host, a[0])?;
                doc.edit(i, &name, None)?;
                Ok(0)
            }
            28 | 31 => pod::property(host, doc, i, slot == 28, a),
            27 | 30 => self.svg_attribute_property(host, doc, i, slot == 27, a),
            29 | 32 | 33 => {
                let name = property_name(host, a[0])?;
                let name = name.as_str();
                let id = match a.u32(1) {
                    0 => false,
                    1 if matches!(name, "id" | "href") => true,
                    _ => return Err(Error::INVALID_ARGUMENT),
                };
                if slot == 29 {
                    let mut text = fonts::name(host, a[2])?;
                    if id && name == "href" {
                        text.insert(0, '#');
                    }
                    doc.edit(i, name, Some(&text))?;
                    return Ok(0);
                }
                let tree = doc.tree.borrow();
                let mut value = tree
                    .presentation_attribute(i, name)
                    .ok_or(Error::INVALID_ARGUMENT)?;
                if id && name == "href" {
                    value = value.strip_prefix('#').ok_or(Error::INVALID_ARGUMENT)?;
                }
                if slot == 32 {
                    fonts::string(host, a[2], a.u32(3), value)
                } else {
                    memory::bytes(
                        host,
                        a[2],
                        &(value.encode_utf16().count() as u32).to_le_bytes(),
                    )
                }
            }
            _ => Err(NOT_IMPLEMENTED),
        }
    }
}
