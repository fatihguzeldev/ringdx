//! Font paths and application loaders come from the host. The returned file
//! is an immutable snapshot and remains readable after loader unregistration.
use super::*;

pub(super) fn face_type(face: &dw::FontFace) -> u32 {
    if face.font_ref().ttc_index().is_some() {
        2
    } else {
        match face.format() {
            dw::OutlineGlyphFormat::Cff | dw::OutlineGlyphFormat::Cff2 => 0,
            _ => 1,
        }
    }
}

pub(super) fn analyze(host: &mut impl Host, file: &dw::FontFile, a: Arguments<'_>) -> Result<u64> {
    let (kind, count) = match file.face_count() {
        Ok(count) if count != 0 => (face_type(&file.face(0)?), count),
        _ => (6, 0),
    };
    let supported = u32::from(count != 0);
    let format = if supported != 0 { kind + 1 } else { 0 };
    let kind = kind.to_le_bytes();
    analysis::publish(
        host,
        [
            (a[0], &supported.to_le_bytes()),
            (a[1], &format.to_le_bytes()),
            (a[2], if a[2] == 0 { &[] } else { &kind }),
            (a[3], &count.to_le_bytes()),
        ],
    )
}

impl Process {
    pub(super) fn container_call(
        &mut self,
        host: &mut impl Host,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<u64> {
        if slot == 46 {
            if a.u32(1) < 4 {
                return Ok(0);
            }
            return Ok(dw::FontFile::container_type(&memory::read::<4>(host, a[0])?).into());
        }
        memory::validate_output(host, a[3], memory::pointer_bytes(host))?;
        if !matches!(a.u32(0), 1 | 2) {
            return Err(Error::INVALID_ARGUMENT);
        }
        let size = a.u32(2) as usize;
        if size > dw::MAX_FILE_BYTES {
            return Err(dw::Error::FILE_FORMAT.into());
        }
        let bytes = memory::read_vec(host, a[1], size)?;
        let file = dw::FontFile::unpack(a.u32(0), &bytes)?;
        self.canvas_output(host, a[3], Canvas::Stream(file))
    }

    pub(super) fn font_file(&self, host: &impl Host, address: u64) -> Result<dw::FontFile> {
        let value = self.canvas_value(host, address, I::WriteFontFile)?;
        match value.as_ref() {
            Canvas::File(file) => Ok(file.clone()),
            Canvas::RemoteFile(loader, record) => record.local(loader),
            _ => Err(Error::INVALID_ARGUMENT),
        }
    }

    pub(super) fn local_file(host: &mut impl Host, path: u64, time: u64) -> Result<dw::FontFile> {
        let path = fonts::name(host, path)?;
        if path.is_empty() {
            return Err(Error::INVALID_ARGUMENT);
        }
        let time = (time != 0)
            .then(|| memory::read(host, time).map(u64::from_le_bytes))
            .transpose()?;
        host.dwrite_local_file(&path, time)
    }

    pub(super) fn create_file(
        &mut self,
        host: &mut impl Host,
        factory: &dw::Factory,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<u64> {
        let p = memory::pointer_bytes(host);
        match slot {
            4 => {
                memory::validate_output(host, a[3], p)?;
                let loader = host.dwrite_collection_loader(a[0])?;
                let key = memory::read_vec(host, a[1], a.u32(2) as usize)?;
                let collection = factory.custom_collection(&loader, &key)?;
                self.canvas_output(host, a[3], Canvas::Collection(collection))
            }
            5 | 6 => {
                let loader = host.dwrite_collection_loader(a[0])?;
                if slot == 5 {
                    factory.register_collection_loader(loader)?;
                } else {
                    factory.unregister_collection_loader(&loader)?;
                }
                Ok(0)
            }
            7 => {
                memory::validate_output(host, a[2], p)?;
                let file = Self::local_file(host, a[0], a[1])?;
                self.canvas_output(host, a[2], Canvas::File(file))
            }
            8 => {
                memory::validate_output(host, a[3], p)?;
                let key = memory::read_vec(host, a[0], a.u32(1) as usize)?;
                let file = match self.canvas_value(host, a[2], I::WriteFontFileLoader) {
                    Ok(value) => match value.as_ref() {
                        Canvas::Http(loader) => {
                            factory
                                .check_file_loader(&(loader.clone() as Rc<dyn dw::FileLoader>))?;
                            return self.canvas_output(
                                host,
                                a[3],
                                Canvas::RemoteFile(loader.clone(), loader.record(&key)?),
                            );
                        }
                        Canvas::Memory(loader) => {
                            factory
                                .check_file_loader(&(loader.clone() as Rc<dyn dw::FileLoader>))?;
                            loader.file(&key)?
                        }
                        Canvas::Loader(file) if key == file.reference_key() => file.clone(),
                        _ => return Err(Error::INVALID_ARGUMENT),
                    },
                    Err(POINTER) => {
                        let loader = host.dwrite_file_loader(a[2])?;
                        factory.custom_font_file(&loader, &key)?
                    }
                    Err(e) => return Err(e),
                };
                self.canvas_output(host, a[3], Canvas::File(file))
            }
            9 => {
                memory::validate_output(host, a[5], p)?;
                if a.u32(1) != 1 || a.u32(4) & !3 != 0 {
                    return Err(Error::INVALID_ARGUMENT);
                }
                let file = self.font_file(host, memory::pointer(host, a[2])?)?;
                if a.u32(3) >= file.face_count()? {
                    return Err(Error::INVALID_ARGUMENT);
                }
                let face = file.face(a.u32(3))?;
                if face_type(&face) != a.u32(0) {
                    return Err(dw::Error::FILE_FORMAT.into());
                }
                if a.u32(4) != 0 {
                    return Err(NOT_IMPLEMENTED);
                }
                self.canvas_output(host, a[5], Canvas::Face(face))
            }
            13 | 14 => {
                let loader: Rc<dyn dw::FileLoader> =
                    match self.canvas_value(host, a[0], I::WriteFontFileLoader) {
                        Ok(value) => match value.as_ref() {
                            Canvas::Http(loader) => loader.clone(),
                            Canvas::Memory(loader) => loader.clone(),
                            _ => return Err(Error::INVALID_ARGUMENT),
                        },
                        Err(POINTER) => host.dwrite_file_loader(a[0])?,
                        Err(e) => return Err(e),
                    };
                if slot == 13 {
                    factory.register_file_loader(loader)?;
                } else {
                    factory.unregister_file_loader(&loader)?;
                }
                Ok(0)
            }
            _ => Err(NOT_IMPLEMENTED),
        }
    }

    pub(super) fn face_files(
        &mut self,
        host: &mut impl Host,
        face: &dw::FontFace,
        a: Arguments<'_>,
    ) -> Result<u64> {
        let count = 1u32.to_le_bytes();
        if a[1] == 0 {
            return memory::bytes(host, a[0], &count);
        }
        memory::validate_output_pair(host, (a[0], 4), (a[1], memory::pointer_bytes(host)))?;
        if u32::from_le_bytes(memory::read(host, a[0])?) == 0 {
            memory::bytes(host, a[0], &count)?;
            return Err(dw::Error::INSUFFICIENT_BUFFER.into());
        }
        let file = self.export(
            Object::Canvas(Rc::new(Canvas::File(face.file().clone()))),
            I::WriteFontFile,
        )?;
        self.publish(
            host,
            &[
                Write {
                    address: a[0],
                    value: Value::Bytes(&count),
                },
                Write {
                    address: a[1],
                    value: Value::Interface(Some(file)),
                },
            ],
        )?;
        Ok(0)
    }
    pub(super) fn file_call(
        &mut self,
        host: &mut impl Host,
        id: u64,
        object: &Canvas,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<u64> {
        match (object, slot) {
            (Canvas::File(f), 3) => {
                self.canvas
                    .tables
                    .reference_key(host, id, f.reference_key(), a)
            }
            (Canvas::File(f), 4) => {
                if let Some(loader) = f.loader() {
                    memory::validate_output(host, a[0], memory::pointer_bytes(host))?;
                    if let Some(loader) = owned::Loader::from_loader(loader) {
                        return self.canvas_output(host, a[0], Canvas::Memory(loader));
                    }
                    if let Some(loader) = remote::Loader::from_loader(loader) {
                        return self.canvas_output(host, a[0], Canvas::Http(loader));
                    }
                    host.dwrite_publish_file_loader(loader, a[0])?;
                    Ok(0)
                } else {
                    self.canvas_output(host, a[0], Canvas::Loader(f.clone()))
                }
            }
            (Canvas::File(f), 5) => analyze(host, f, a),
            (Canvas::Loader(f), 3) => {
                if a.u32(1) as usize != f.reference_key().len()
                    || memory::read_vec(host, a[0], a.u32(1) as usize)? != f.reference_key()
                {
                    return Err(Error::INVALID_ARGUMENT);
                }
                self.canvas_output(host, a[2], Canvas::Stream(f.clone()))
            }
            (Canvas::Stream(f), 3) => {
                self.canvas
                    .tables
                    .fragment(host, id, f.revision(), || f.fragment(a[1], a[2]), a)
            }
            (Canvas::Stream(_), 4) => {
                self.canvas.tables.release(host, id, a[0], false);
                Ok(0)
            }
            (Canvas::Stream(f), 5) => {
                memory::bytes(host, a[0], &(f.bytes().len() as u64).to_le_bytes())
            }
            (Canvas::Stream(f), 6) => memory::bytes(host, a[0], &f.revision().to_le_bytes()),
            _ => Err(NOT_IMPLEMENTED),
        }
    }
}
