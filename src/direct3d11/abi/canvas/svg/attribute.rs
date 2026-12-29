//! The element retains each bound attribute. The reverse link is weak, so
//! an attribute can outlive a released document and be attached again.
use super::*;
use d2::SvgAttribute as Value;
use std::rc::Weak;

struct Location {
    doc: Weak<Document>,
    index: usize,
    name: String,
}
pub(in crate::direct3d11::abi) struct Attribute {
    pub(in crate::direct3d11::abi::canvas) factory: Rc<Canvas>,
    value: RefCell<Value>,
    location: RefCell<Option<Location>>,
}
impl Attribute {
    fn new(factory: &Rc<Canvas>, value: Value) -> Self {
        Self {
            factory: factory.clone(),
            value: RefCell::new(value),
            location: RefCell::default(),
        }
    }
    pub(in crate::direct3d11::abi::canvas) fn interface(&self) -> I {
        match *self.value.borrow() {
            Value::Paint(_) => I::D2dSvgPaint,
            Value::Path(_) => I::D2dSvgPathData,
            Value::Points(_) => I::D2dSvgPointCollection,
            Value::Dashes(_) => I::D2dSvgStrokeDashArray,
        }
    }
    pub(in crate::direct3d11::abi::canvas) fn owner(&self) -> Option<(Rc<Document>, usize)> {
        let loc = self.location.borrow();
        let loc = loc.as_ref()?;
        Some((loc.doc.upgrade()?, loc.index))
    }
    fn replace(&self, next: Value) -> Result<u64> {
        let text = next.text()?;
        if let Some(loc) = self.location.borrow().as_ref()
            && let Some(doc) = loc.doc.upgrade()
        {
            doc.tree
                .try_borrow_mut()
                .map_err(|_| Error::INVALID_CALL)?
                .set_presentation_attribute(loc.index, &loc.name, &text)?;
        }
        self.value.replace(next);
        Ok(0)
    }
}
impl Document {
    fn bind(self: &Rc<Self>, index: usize, name: String, value: Rc<Attribute>) {
        value.location.replace(Some(Location {
            doc: Rc::downgrade(self),
            index,
            name: name.clone(),
        }));
        if let Some(old) = self.attributes.borrow_mut().insert((index, name), value) {
            old.location.take();
        }
    }
    pub(super) fn edit(&self, index: usize, name: &str, value: Option<&str>) -> Result<()> {
        let mut tree = self
            .tree
            .try_borrow_mut()
            .map_err(|_| Error::INVALID_CALL)?;
        let mut attrs = self.attributes.borrow_mut();
        let mut replaced = Vec::new();
        if name == "style" {
            for property in ["fill", "stroke", "d", "points", "stroke-dasharray"] {
                let key = (index, property.to_owned());
                if attrs.contains_key(&key) {
                    replaced.push((
                        key,
                        tree.presentation_attribute(index, property)
                            .map(str::to_owned),
                    ));
                }
            }
        }
        if let Some(text) = value {
            tree.set_presentation_attribute(index, name, text)?;
        } else {
            tree.remove_attribute(index, name)?;
        }
        if let Some(old) = attrs.remove(&(index, name.to_owned())) {
            old.location.take();
        }
        for (key, prev) in replaced {
            if prev.as_deref() != tree.presentation_attribute(index, &key.1)
                && let Some(old) = attrs.remove(&key)
            {
                old.location.take();
            }
        }
        Ok(())
    }
}
impl Process {
    pub(super) fn svg_attribute_property(
        &mut self,
        host: &mut impl Host,
        doc: &Rc<Document>,
        index: usize,
        set: bool,
        a: Arguments<'_>,
    ) -> Result<u64> {
        let name = property_name(host, a[0])?;
        let valid = match name.as_str() {
            "points" => matches!(
                doc.tree.borrow().tag_name(index),
                Some("polyline" | "polygon")
            ),
            "d" => doc.tree.borrow().tag_name(index) == Some("path"),
            "fill" | "stroke" | "stroke-dasharray" => true,
            _ => false,
        };
        if !valid {
            return Err(Error::INVALID_ARGUMENT);
        }
        if set {
            let obj = self.canvas_value(host, a[1], I::D2dSvgAttribute)?;
            let Canvas::SvgAttribute(attr) = obj.as_ref() else {
                return Err(NO_INTERFACE);
            };
            if !Rc::ptr_eq(&doc.factory, &attr.factory) {
                return Err(d2::Error::WRONG_RESOURCE_DOMAIN.into());
            }
            if !attr.value.borrow().accepts(&name) || attr.owner().is_some() {
                return Err(Error::INVALID_ARGUMENT);
            }
            let text = attr.value.borrow().text()?;
            doc.tree
                .borrow_mut()
                .set_presentation_attribute(index, &name, &text)?;
            doc.bind(index, name, attr.clone());
        } else {
            let iid = I::from_iid(&memory::read(host, a[1])?);
            memory::validate_output(host, a[2], memory::pointer_bytes(host))?;
            let bound = doc.attributes.borrow().get(&(index, name.clone())).cloned();
            let attr = if let Some(existing) = &bound {
                existing.clone()
            } else {
                let tree = doc.tree.borrow();
                let text = tree
                    .presentation_attribute(index, &name)
                    .ok_or(Error::INVALID_ARGUMENT)?;
                Rc::new(Attribute::new(&doc.factory, Value::parse(&name, text)?))
            };
            let Some(iid) = iid.filter(|&iid| attr.interface().derives(iid)) else {
                self.output_optional(host, a[2], None, I::Unknown)?;
                return Err(NO_INTERFACE);
            };
            self.output(
                host,
                a[2],
                Object::Canvas(Rc::new(Canvas::SvgAttribute(attr.clone()))),
                iid,
            )?;
            if bound.is_none() {
                doc.bind(index, name, attr);
            }
        }
        Ok(0)
    }
    pub(super) fn svg_create_attribute(
        &mut self,
        host: &mut impl Host,
        doc: &Document,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<u64> {
        let out = a[match slot {
            11 => 3,
            12 | 13 => 2,
            _ => 4,
        }];
        memory::validate_output(host, out, memory::pointer_bytes(host))?;
        let value = match slot {
            11 => Value::Paint(d2::SvgPaint {
                kind: a.u32(0),
                color: if a[1] == 0 {
                    [0., 0., 0., 1.]
                } else {
                    floats(host, a[1])?
                },
                id: if a[2] == 0 {
                    String::new()
                } else {
                    fonts::name(host, a[2])?
                },
            }),
            12 => Value::Dashes(arrays::dashes(host, a[0], a.u32(1), true)?),
            13 => Value::Points(arrays::points(host, a[0], a.u32(1))?),
            14 => Value::Path(d2::SvgPathData {
                segments: arrays::segments(host, a[0], a.u32(1))?,
                commands: arrays::commands(host, a[2], a.u32(3))?,
            }),
            _ => return Err(NOT_IMPLEMENTED),
        };
        value.text()?;
        self.canvas_output(
            host,
            out,
            Canvas::SvgAttribute(Rc::new(Attribute::new(&doc.factory, value))),
        )
    }

    pub(in crate::direct3d11::abi::canvas) fn svg_attribute_call(
        &mut self,
        host: &mut impl Host,
        attr: &Attribute,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<u64> {
        match slot {
            3 => return self.canvas_reference(host, a[0], &attr.factory),
            4 => {
                let el = attr.owner().map(|(doc, i)| doc.element(i));
                return self.output_optional(host, a[0], el, I::D2dSvgElement);
            }
            5 => {
                return self.canvas_output(
                    host,
                    a[0],
                    Canvas::SvgAttribute(Rc::new(Attribute::new(
                        &attr.factory,
                        attr.value.borrow().clone(),
                    ))),
                );
            }
            _ => {}
        }
        let value = attr.value.borrow();
        let next = match &*value {
            Value::Paint(p) => {
                let mut paint = p.clone();
                match slot {
                    6 => paint.kind = a.u32(0),
                    7 => return Ok(paint.kind.into()),
                    8 => paint.color = floats(host, a[0])?,
                    9 => {
                        return memory::bytes(
                            host,
                            a[0],
                            paint.color.map(f32::to_le_bytes).as_flattened(),
                        );
                    }
                    10 => paint.id = fonts::name(host, a[0])?,
                    11 => return fonts::string(host, a[0], a.u32(1), &paint.id),
                    12 => return Ok(paint.id.encode_utf16().count() as u64),
                    _ => return Err(NOT_IMPLEMENTED),
                }
                Value::Paint(paint)
            }
            Value::Path(path) if slot == 14 => {
                let Canvas::Drawing(factory, _) = attr.factory.as_ref() else {
                    return Err(NO_INTERFACE);
                };
                let geometry = path.geometry(factory, geometry::fill_mode(a.u32(0))?)?;
                return self.canvas_output(
                    host,
                    a[1],
                    Canvas::Geometry {
                        factory: attr.factory.clone(),
                        geometry,
                        shape: geometry::Shape::Path,
                    },
                );
            }
            _ => match arrays::call(host, &value, slot, a)? {
                arrays::Action::Update(next) => next,
                arrays::Action::Read(result) => return Ok(result),
            },
        };
        drop(value);
        attr.replace(next)
    }
}
