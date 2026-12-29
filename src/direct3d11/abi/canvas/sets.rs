//! Immutable DirectWrite sets, in SDK vtable order (overloads are reversed).
use super::super::{DwriteObject, InterfaceRef};
use super::*;
use std::cell::Cell;
mod ranges;

fn properties(host: &impl Host, address: u64, count: u32) -> Result<Vec<dw::FontProperty>> {
    if count == 0 {
        return Ok(Vec::new());
    }
    let p = memory::pointer_bytes(host);
    let len = (count as usize)
        .checked_mul(p * 3)
        .ok_or(Error::INVALID_ARGUMENT)?;
    let records = memory::read_vec(host, address, len)?;
    let mut values = Vec::new();
    values
        .try_reserve_exact(count as usize)
        .map_err(|_| Error::OUT_OF_MEMORY)?;
    let mut bytes = 0usize;
    for record in records.chunks_exact(p * 3) {
        let id = memory::at_u32(record, 0);
        if !(1..=13).contains(&id) {
            return Err(Error::INVALID_ARGUMENT);
        }
        let value = fonts::name(host, memory::at_pointer(host, record, p))?;
        let locale = memory::at_pointer(host, record, p * 2);
        let locale = if locale != 0 {
            fonts::name(host, locale)?
        } else {
            String::new()
        };
        bytes += value.len() + locale.len();
        if bytes > 16 * 1024 * 1024 {
            return Err(Error::OUT_OF_MEMORY);
        }
        values.push(dw::FontProperty { id, value, locale });
    }
    Ok(values)
}

#[derive(Default)]
pub(in super::super) struct Queue {
    token: Cell<u32>,
    generation: Rc<Cell<u64>>,
    downloads: dw::FontDownloads,
    listeners: RefCell<Vec<(u32, Rc<dyn DwriteObject>)>>,
}
impl Queue {
    pub(super) fn call(
        &self,
        host: &mut impl Host,
        id: u64,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<u64> {
        match slot {
            3 => {
                memory::validate_output(host, a[1], 4)?;
                let listener = host.dwrite_retain_object(a[0])?;
                let token = self
                    .token
                    .get()
                    .checked_add(1)
                    .ok_or(Error::OUT_OF_MEMORY)?;
                self.listeners
                    .borrow_mut()
                    .try_reserve(1)
                    .map_err(|_| Error::OUT_OF_MEMORY)?;
                memory::bytes(host, a[1], &token.to_le_bytes())?;
                self.listeners.borrow_mut().push((token, listener));
                self.token.set(token);
                Ok(0)
            }
            4 => {
                let mut list = self.listeners.borrow_mut();
                let pos = list
                    .iter()
                    .position(|(id, _)| *id == a.u32(0))
                    .ok_or(Error::INVALID_ARGUMENT)?;
                let retired = list.remove(pos);
                drop(list);
                drop(retired);
                Ok(0)
            }
            5 => Ok(self.downloads.is_empty().into()),
            6 => {
                let context = (a[0] != 0)
                    .then(|| host.dwrite_retain_object(a[0]))
                    .transpose()?;
                let listeners = self.listeners.borrow().clone();
                let queue = InterfaceRef {
                    id,
                    interface: I::WriteFontDownloadQueue,
                };
                let generation = self.generation.clone();
                let context_address = a[0];
                let started = self.downloads.begin(move |result| {
                    generation.set(generation.get().wrapping_add(1));
                    for (_, listener) in listeners {
                        listener.download_completed(queue, context_address, result);
                    }
                    if let Some(listener) = context {
                        listener.download_completed(queue, context_address, result);
                    }
                })?;
                Ok(u64::from(!started))
            }
            7 => {
                self.downloads.cancel();
                Ok(0)
            }
            8 => Ok(self.generation.get()),
            _ => Err(NOT_IMPLEMENTED),
        }
    }
}

impl Process {
    pub(super) fn font_set(&self, host: &impl Host, address: u64) -> Result<dw::FontSet> {
        let value = self.canvas_value(host, address, I::WriteFontSet)?;
        let Canvas::Set(set) = value.as_ref() else {
            return Err(Error::INVALID_ARGUMENT);
        };
        Ok(set.clone())
    }

    pub(super) fn face_of(
        &self,
        host: &impl Host,
        address: u64,
        interface: I,
    ) -> Result<dw::FontFace> {
        match self.canvas_value(host, address, interface)?.as_ref() {
            Canvas::RemoteReference(r) => Ok(r.face()?),
            Canvas::Face(f) | Canvas::Reference(f) => Ok(f.clone()),
            Canvas::Font { font, .. } => Ok(font.face.clone()),
            _ => Err(Error::INVALID_ARGUMENT),
        }
    }

    pub(super) fn create_set(
        &mut self,
        host: &mut impl Host,
        factory: &dw::Factory,
        queue: &Canvas,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<u64> {
        match slot {
            33 | 34 | 48 => {
                let axes = if slot == 48 {
                    axes::read(host, a[3], a.u32(4))?
                } else {
                    Rc::default()
                };
                let out = if slot == 48 {
                    a[5]
                } else if slot == 34 {
                    a[4]
                } else {
                    a[3]
                };
                if slot != 34
                    && let Canvas::RemoteFile(loader, record) =
                        self.canvas_value(host, a[0], I::WriteFontFile)?.as_ref()
                {
                    let Canvas::Downloads(queue) = queue else {
                        unreachable!()
                    };
                    if a.u32(2) > 3 {
                        return Err(Error::INVALID_ARGUMENT);
                    }
                    let r = remote::Reference {
                        loader: loader.clone(),
                        record: record.clone(),
                        index: a.u32(1),
                        simulations: a.u32(2),
                        queue: queue.downloads.clone(),
                        axes,
                    };
                    return self.canvas_output(host, out, Canvas::RemoteReference(r));
                }
                let (file, i) = if slot != 34 {
                    (self.font_file(host, a[0])?, 1)
                } else {
                    (Self::local_file(host, a[0], a[1])?, 2)
                };
                let index = a.u32(i);
                if index >= file.face_count()? || a.u32(i + 1) & !3 != 0 {
                    return Err(Error::INVALID_ARGUMENT);
                }
                let mut face = file.face(index)?;
                if !axes.is_empty() {
                    face = face.resource()?.create_face(&axes)?;
                }
                self.canvas_output(
                    host,
                    out,
                    Canvas::Reference(face.with_simulations(a.u32(i + 1))?),
                )
            }
            49 => {
                let face = self.font_file(host, a[0])?.face(a.u32(1))?;
                self.canvas_output(host, a[2], Canvas::FontResource(face.resource()?))
            }
            35 | 50 => {
                let set = factory.system_collection().font_set();
                self.canvas_output(host, a[usize::from(slot == 50)], Canvas::Set(set))
            }
            51 | 52 => {
                let model = fonts::family_model(a.u32(1))?;
                let c = if slot == 51 {
                    if let Some(fonts) = host.dwrite_system_fonts(false)? {
                        self.refresh_system_fonts(fonts);
                    }
                    factory.system_collection().regroup(model)?
                } else {
                    self.font_set(host, a[0])?.collection_model(model)?
                };
                self.canvas_output(host, a[2], Canvas::Collection(c))
            }
            36 | 53 => self.canvas_output(host, a[0], Canvas::SetBuilder(RefCell::default())),
            37 => {
                let collection = self.font_set(host, a[0])?.collection()?;
                self.canvas_output(host, a[1], Canvas::Collection(collection))
            }
            _ => Err(NOT_IMPLEMENTED),
        }
    }

    pub(super) fn set_call(
        &mut self,
        host: &mut impl Host,
        object: &Canvas,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<u64> {
        match object {
            Canvas::SetBuilder(b) => match slot {
                3 | 4 => {
                    let props = if slot == 3 {
                        properties(host, a[1], a.u32(2))?
                    } else {
                        Vec::new()
                    };
                    let object = self.canvas_value(host, a[0], I::WriteFontFaceReference)?;
                    if let Canvas::RemoteReference(r) = object.as_ref()
                        && props.iter().any(|p| matches!(p.id, 1 | 2))
                    {
                        let factory = self
                            .canvas
                            .fonts
                            .create_factory(dw::FactoryType::Shared, &dw::FACTORY_IID)?;
                        let fallback = factory
                            .system_collection()
                            .fallback("")
                            .next()
                            .cloned()
                            .ok_or(dw::Error::NO_FONT)?;
                        b.borrow_mut()
                            .add_remote(Rc::new(r.clone()), fallback, props)?;
                    } else {
                        let face = self.face_of(host, a[0], I::WriteFontFaceReference)?;
                        b.borrow_mut().add_face(face, props)?;
                    }
                    Ok(0)
                }
                5 => {
                    let set = self.font_set(host, a[0])?;
                    b.borrow_mut().add_set(&set)?;
                    Ok(0)
                }
                6 => self.canvas_output(host, a[0], Canvas::Set(b.borrow().snapshot()?)),
                8 => {
                    let axes = axes::read(host, a[3], a.u32(4))?;
                    let ranges = ranges::read(host, a[5], a.u32(6))?;
                    let props = properties(host, a[7], a.u32(8))?;
                    let file = self.font_file(host, a[0])?;
                    let face = file
                        .face(a.u32(1))?
                        .resource()?
                        .create_face(&axes)?
                        .with_simulations(a.u32(2))?;
                    b.borrow_mut().add_font(face, props, ranges)?;
                    Ok(0)
                }
                7 | 9 => {
                    let file = if slot == 7 {
                        self.font_file(host, a[0])?
                    } else {
                        Self::local_file(host, a[0], 0)?
                    };
                    b.borrow_mut().add_file(&file)?;
                    Ok(0)
                }
                _ => Err(NOT_IMPLEMENTED),
            },
            Canvas::Set(set) => match slot {
                3 => Ok(set.len() as u64),
                4 | 22 if let Some(reference) = set.remote(a.u32(0) as usize) => {
                    let reference = (reference.as_ref() as &dyn std::any::Any)
                        .downcast_ref::<remote::Reference>()
                        .ok_or(Error::INVALID_ARGUMENT)?;
                    self.canvas_output(host, a[1], Canvas::RemoteReference(reference.clone()))
                }
                4 | 22 => self.canvas_output(
                    host,
                    a[1],
                    Canvas::Reference(set.font(a.u32(0) as usize)?.face.clone()),
                ),
                5 | 6 => {
                    let face = self.face_of(
                        host,
                        a[0],
                        if slot == 5 {
                            I::WriteFontFaceReference
                        } else {
                            I::WriteFontFace
                        },
                    )?;
                    fonts::found(host, a, set.find(&face))
                }
                7 | 8 => {
                    let locales = (slot == 8).then(|| fonts::name(host, a[1])).transpose()?;
                    let entries = set.values(a.u32(0), locales.as_deref())?;
                    self.canvas_output(
                        host,
                        a[if slot == 7 { 1 } else { 2 }],
                        Canvas::StringList(entries),
                    )
                }
                9 => {
                    let strings = set.property(a.u32(0) as usize, a.u32(1))?;
                    self.optional_strings(host, a[3], a[2], strings)
                }
                10 => {
                    let props = properties(host, a[0], 1)?;
                    memory::bytes(
                        host,
                        a[1],
                        &(set.occurrences(&props[0])? as u32).to_le_bytes(),
                    )
                }
                11 => {
                    let name = fonts::name(host, a[0])?;
                    let attrs = fonts::attrs(a.u32(1), a.u32(2), a.u32(3))?;
                    self.canvas_output(host, a[4], Canvas::Set(set.matching(&name, attrs)?))
                }
                12 => {
                    let props = properties(host, a[0], a.u32(1))?;
                    self.canvas_output(host, a[2], Canvas::Set(set.filtered(&props)?))
                }
                27 => Ok(set.source(a.u32(0) as usize).map_or(0, |s| s.kind().into())),
                28 => Ok(set
                    .source(a.u32(0) as usize)
                    .map_or(0, |s| s.name().encode_utf16().count() as u64)),
                29 => fonts::string(host, a[1], a.u32(2), set.source(a.u32(0) as usize)?.name()),
                30 => {
                    let explicit = axes::read(host, a[0], a.u32(1))?;
                    let attrs = fonts::attrs(a.u32(2), a.u32(3), a.u32(4))?;
                    let values = attrs.derived_axes(&explicit, f32::from_bits(a.u32(5)))?;
                    let count = values.len() as u32;
                    axes::write(host, &values, a[6], count, None)?;
                    Ok(count.into())
                }
                13..=21 | 31 => self.filter_set(host, set, slot, a),
                23 => self.canvas_output(
                    host,
                    a[1],
                    Canvas::FontResource(set.face(a.u32(0) as usize)?.resource()?),
                ),
                24 => self.canvas_output(host, a[1], Canvas::Face(set.face(a.u32(0) as usize)?)),
                25 if let Some(reference) = set.remote(a.u32(0) as usize) => {
                    Ok(reference.source().locality()?.into())
                }
                25 => Ok(if (a.u32(0) as usize) < set.len() {
                    2
                } else {
                    0
                }),
                _ => Err(NOT_IMPLEMENTED),
            },
            Canvas::StringList(entries) => {
                if slot == 3 {
                    return Ok(entries.len() as u64);
                }
                let (locale, value) = entries
                    .get(a.u32(0) as usize)
                    .ok_or(Error::INVALID_ARGUMENT)?;
                let text = if slot < 6 { locale } else { value };
                match slot {
                    4 | 6 => memory::bytes(
                        host,
                        a[1],
                        &(text.encode_utf16().count() as u32).to_le_bytes(),
                    ),
                    5 | 7 => fonts::string(host, a[1], a.u32(2), text),
                    _ => Err(NOT_IMPLEMENTED),
                }
            }
            _ => Err(NOT_IMPLEMENTED),
        }
    }

    pub(super) fn reference_call(
        &mut self,
        host: &mut impl Host,
        face: &dw::FontFace,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<u64> {
        match slot {
            3 | 17 => self.canvas_output(host, a[0], Canvas::Face(face.clone())),
            18 => Ok(face.resource()?.axes().len() as u64),
            19 => axes::write(host, &face.font_axis_values()?, a[0], a.u32(1), None),
            4 => self.canvas_output(host, a[1], Canvas::Face(face.with_simulations(a.u32(0))?)),
            5 => Ok(self
                .face_of(host, a[0], I::WriteFontFaceReference)
                .is_ok_and(|f| f.same_instance(face))
                .into()),
            6 => Ok(face.index().into()),
            7 => Ok(face.simulations().into()),
            8 => self.canvas_output(host, a[0], Canvas::File(face.file().clone())),
            9 | 10 => Ok(face.bytes().len() as u64),
            11 => memory::bytes(host, a[0], &face.file().revision().to_le_bytes()),
            12 => Ok(2),
            13 => Ok(0),
            14 | 15 => {
                validate_units(host, a[0], a.u32(1))?;
                Ok(0)
            }
            16 => {
                face.file().fragment(a[0], a[1])?;
                Ok(0)
            }
            _ => Err(NOT_IMPLEMENTED),
        }
    }
    pub(super) fn optional_strings(
        &mut self,
        host: &mut impl Host,
        out: u64,
        exists: u64,
        names: Option<dw::LocalizedStrings>,
    ) -> Result<u64> {
        memory::validate_output_pair(host, (out, memory::pointer_bytes(host)), (exists, 4))?;
        let reference = names
            .map(|s| {
                self.export(
                    Object::Canvas(Rc::new(Canvas::Strings(s))),
                    I::WriteLocalizedStrings,
                )
            })
            .transpose()?;
        self.publish(
            host,
            &[
                Write {
                    address: out,
                    value: Value::Interface(reference),
                },
                Write {
                    address: exists,
                    value: Value::Bytes(&u32::from(reference.is_some()).to_le_bytes()),
                },
            ],
        )?;
        Ok(0)
    }
}
pub(super) fn validate_units(host: &impl Host, address: u64, count: u32) -> Result<()> {
    if count != 0 {
        let bytes = (count as usize)
            .checked_mul(2)
            .ok_or(Error::INVALID_ARGUMENT)?;
        memory::span(host, address, bytes)?;
        host.validate_read(address, bytes)?;
    }
    Ok(())
}
