//! Keys remain valid while the loader is retained. Cache files weakly since
//! each live file holds its loader, including while a face outlives its caller.
use super::super::DwriteObject;
use super::*;
use read_fonts::model::Blob;
use std::any::Any;

struct Record {
    data: Blob,
    file: RefCell<dw::WeakFontFile>,
    _owner: Option<Rc<dyn DwriteObject>>,
}
#[derive(Default)]
pub(in super::super) struct Loader(RefCell<Vec<Rc<Record>>>);

impl Loader {
    fn record(&self, key: &[u8]) -> dw::Result<Rc<Record>> {
        let index =
            u32::from_le_bytes(key.try_into().map_err(|_| dw::Error::INVALID_ARGUMENT)?) as usize;
        self.0
            .borrow()
            .get(index)
            .cloned()
            .ok_or(dw::Error::INVALID_ARGUMENT)
    }
    pub(super) fn file(self: &Rc<Self>, key: &[u8]) -> Result<dw::FontFile> {
        let record = self.record(key)?;
        if let Some(file) = record.file.borrow().get() {
            return Ok(file);
        }
        let file = dw::FontFile::custom(record.data.clone(), 0, self.clone(), key.to_vec());
        record.file.replace(file.downgrade());
        Ok(file)
    }
    pub(super) fn from_loader(loader: &Rc<dyn dw::FileLoader>) -> Option<Rc<Self>> {
        (loader.clone() as Rc<dyn Any>).downcast().ok()
    }
}

impl dw::FileLoader for Loader {
    fn open(&self, key: &[u8]) -> dw::Result<Rc<dyn dw::FontStream>> {
        Ok(self.record(key)?)
    }
}
impl dw::FontStream for Record {
    fn file_size(&self) -> dw::Result<u64> {
        Ok(self.data.len() as u64)
    }
    fn revision(&self) -> dw::Result<u64> {
        Ok(0)
    }
    fn read_fragment(&self, offset: u64, len: usize) -> dw::Result<Box<dyn AsRef<[u8]> + '_>> {
        let offset = usize::try_from(offset).map_err(|_| dw::Error::INVALID_ARGUMENT)?;
        let bytes = self
            .data
            .get(offset..)
            .and_then(|b| b.get(..len))
            .ok_or(dw::Error::INVALID_ARGUMENT)?;
        Ok(Box::new(bytes))
    }
}
impl Process {
    pub(super) fn memory_call(
        &mut self,
        host: &mut impl Host,
        loader: &Rc<Loader>,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<u64> {
        match slot {
            3 => {
                if a.u32(1) != 4 {
                    return Err(Error::INVALID_ARGUMENT);
                }
                let key = memory::read::<4>(host, a[0])?;
                self.canvas_output(host, a[2], Canvas::Stream(loader.file(&key)?))
            }
            4 => {
                memory::validate_output(host, a[4], memory::pointer_bytes(host))?;
                let factory = self.canvas_value(host, a[0], I::WriteFactory)?;
                let Canvas::Writing(factory, ..) = factory.as_ref() else {
                    return Err(Error::INVALID_ARGUMENT);
                };
                factory.check_file_loader(&(loader.clone() as Rc<dyn dw::FileLoader>))?;
                let size = a.u32(2) as usize;
                if size == 0 || size > dw::MAX_FILE_BYTES {
                    return Err(Error::INVALID_ARGUMENT);
                }
                let bytes = memory::read_vec(host, a[1], size)?;
                let owner = (a[3] != 0)
                    .then(|| host.dwrite_retain_object(a[3]))
                    .transpose()?;
                let record = Rc::new(Record {
                    data: bytes.into(),
                    file: Default::default(),
                    _owner: owner,
                });
                let index =
                    u32::try_from(loader.0.borrow().len()).map_err(|_| Error::OUT_OF_MEMORY)?;
                loader
                    .0
                    .borrow_mut()
                    .try_reserve(1)
                    .map_err(|_| Error::OUT_OF_MEMORY)?;
                let file = dw::FontFile::custom(
                    record.data.clone(),
                    0,
                    loader.clone(),
                    index.to_le_bytes().to_vec(),
                );
                record.file.replace(file.downgrade());
                self.canvas_output(host, a[4], Canvas::File(file))?;
                loader.0.borrow_mut().push(record);
                Ok(0)
            }
            5 => Ok(loader.0.borrow().len() as u64),
            _ => Err(NOT_IMPLEMENTED),
        }
    }
}
