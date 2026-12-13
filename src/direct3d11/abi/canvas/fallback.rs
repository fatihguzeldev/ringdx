//! This adapter borrows one host text span per request. The fallback and any
//! returned font own their collection snapshot independently from the host.
use super::*;
use fonts::{attrs, name};

pub(in super::super) struct Builder {
    mappings: dw::FontFallbackBuilder,
    collection: dw::FontCollection,
}

impl Process {
    pub(super) fn create_fallback(
        &mut self,
        host: &mut impl Host,
        factory: &dw::Factory,
        slot: u32,
        out: u64,
    ) -> Result<u64> {
        if let Some(fonts) = host.dwrite_system_fonts(false)? {
            self.refresh_system_fonts(fonts);
        }
        let collection = factory.system_collection();
        let object = if slot == 26 {
            Canvas::Fallback(dw::FontFallback::system(collection))
        } else {
            Canvas::Builder(RefCell::new(Builder {
                mappings: dw::FontFallbackBuilder::with_base(collection.clone()),
                collection,
            }))
        };
        self.canvas_output(host, out, object)
    }

    pub(super) fn fallback(&self, host: &impl Host, address: u64) -> Result<dw::FontFallback> {
        let object = self.canvas_value(host, address, I::WriteFontFallback)?;
        let Canvas::Fallback(fallback) = object.as_ref() else {
            return Err(Error::INVALID_ARGUMENT);
        };
        Ok(fallback.clone())
    }
    pub(super) fn collection(&self, host: &impl Host, address: u64) -> Result<dw::FontCollection> {
        let object = self.canvas_value(host, address, I::WriteFontCollection)?;
        let Canvas::Collection(collection) = object.as_ref() else {
            return Err(Error::INVALID_ARGUMENT);
        };
        Ok(collection.clone())
    }
    pub(super) fn builder_call(
        &mut self,
        host: &mut impl Host,
        state: &RefCell<Builder>,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<u64> {
        match slot {
            3 => {
                let (n, m) = (a.u32(1), a.u32(3));
                if n == 0 || m == 0 || n > 0x110000 || m > 65536 {
                    return Err(Error::INVALID_ARGUMENT);
                }
                let mut ranges = Vec::new();
                ranges
                    .try_reserve_exact(n as usize)
                    .map_err(|_| Error::OUT_OF_MEMORY)?;
                ranges.extend(
                    memory::read_vec(host, a[0], n as usize * 8)?
                        .chunks_exact(8)
                        .map(|v| memory::at_u32(v, 0)..=memory::at_u32(v, 4)),
                );
                let mut units = 0;
                let mut families = Vec::new();
                families
                    .try_reserve_exact(m as usize)
                    .map_err(|_| Error::OUT_OF_MEMORY)?;
                for pointer in memory::pointers(host, a[2], m)? {
                    let family = name(host, pointer?)?;
                    units += family.len();
                    if units > 16 * 1024 * 1024 {
                        return Err(Error::OUT_OF_MEMORY);
                    }
                    families.push(family);
                }
                let collection = if a[4] == 0 {
                    state.borrow().collection.clone()
                } else {
                    self.collection(host, a[4])?
                };
                let mapping = dw::FontMapping {
                    collection,
                    families,
                    ranges,
                    locale: (a[5] != 0).then(|| name(host, a[5])).transpose()?,
                    base_family: (a[6] != 0).then(|| name(host, a[6])).transpose()?,
                    scale: f32::from_bits(a.u32(7)),
                };
                state.borrow_mut().mappings.add_mapping(mapping)?;
                Ok(0)
            }
            4 => {
                let f = self.fallback(host, a[0])?;
                state.borrow_mut().mappings.checked_append(&f)?;
                Ok(0)
            }
            5 => {
                let fallback = state.borrow().mappings.build_bounded()?;
                self.canvas_output(host, a[0], Canvas::Fallback(fallback))
            }
            _ => Err(NOT_IMPLEMENTED),
        }
    }
    pub(super) fn map_characters(
        &mut self,
        host: &mut impl Host,
        fallback: &dw::FontFallback,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<u64> {
        let p = memory::pointer_bytes(host);
        let (length_out, font_out, scale_out) = if slot == 4 {
            (a[7], a[9], a[8])
        } else {
            (a[8], a[9], a[10])
        };
        memory::validate_output_pair(host, (length_out, 4), (font_out, p))?;
        memory::validate_output_pair(host, (scale_out, 4), (font_out, p))?;
        memory::validate_output_pair(host, (length_out, 4), (scale_out, 4))?;
        let (attrs, axes) = if slot == 4 {
            let axes = axes::read(host, a[5], a.u32(6))?;
            (
                dw::FontAttributes::default().with_axes(axes.iter().copied()),
                axes,
            )
        } else {
            (attrs(a.u32(5), a.u32(7), a.u32(6))?, Rc::default())
        };
        let base = if a[3] == 0 {
            fallback.base()
        } else {
            self.collection(host, a[3])?
        };
        let family = if a[4] == 0 {
            String::new()
        } else {
            name(host, a[4])?
        };
        if a[0] == 0 {
            return Err(POINTER);
        }
        let start = a.u32(1);
        let length = a.u32(2);
        let end = start.checked_add(length).ok_or(Error::INVALID_ARGUMENT)?;
        let (n, mapped, scale) = if length == 0 {
            (0, None, 1.)
        } else {
            let source = host.dwrite_text_span(a[0], start..end)?;
            if source.text.is_empty() || source.text.len() > length as usize {
                return Err(Error::INVALID_ARGUMENT);
            }
            fallback.map_prefix(&base, &family, attrs, &source.locale, &source.text)
        };
        let font = if let Some((collection, face)) = mapped {
            let (object, iid) = if slot == 4 {
                let instance = face.resource()?.create_face(&axes)?;
                (Canvas::Face(instance), I::WriteFontFace5)
            } else {
                let (index, font) = collection.font_for_face(&face).ok_or(dw::Error::NO_FONT)?;
                let font = font.clone();
                let collection = Rc::new(Canvas::Collection(collection));
                let family = Rc::new(Canvas::Family { collection, index });
                (Canvas::Font { family, font }, I::WriteFont)
            };
            Some(self.export(Object::Canvas(Rc::new(object)), iid)?)
        } else {
            None
        };
        self.publish(
            host,
            &[
                Write {
                    address: length_out,
                    value: Value::Bytes(&(n as u32).to_le_bytes()),
                },
                Write {
                    address: font_out,
                    value: Value::Interface(font),
                },
                Write {
                    address: scale_out,
                    value: Value::Bytes(&scale.to_le_bytes()),
                },
            ],
        )?;
        Ok(0)
    }
}
