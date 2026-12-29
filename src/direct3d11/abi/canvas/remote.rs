//! Ring3 owns URL resolution, permission, transport and virtual events. A
//! loader key only names a source explicitly supplied to this loader.
use super::super::DwriteEvent;
use super::*;
use std::{any::Any, cell::Cell};

pub(in super::super) struct Loader {
    referrer: Option<String>,
    headers: Option<String>,
    records: RefCell<Vec<Rc<Record>>>,
}
pub(in super::super) struct Record {
    font: Rc<dw::RemoteFont>,
    key: [u8; 4],
    local: RefCell<dw::WeakFontFile>,
}
#[derive(Clone)]
pub(in super::super) struct Reference {
    pub(super) loader: Rc<Loader>,
    pub(super) record: Rc<Record>,
    pub(super) index: u32,
    pub(super) axes: Rc<[dw::FontAxisValue]>,
    pub(super) simulations: u32,
    pub(super) queue: dw::FontDownloads,
}

impl Record {
    pub(super) fn local(&self, loader: &Rc<Loader>) -> dw::Result<dw::FontFile> {
        let file = self.font.file()?;
        if let Some(cached) =
            self.local.borrow().get().filter(|f| {
                f.revision() == file.revision() && f.bytes().len() == file.bytes().len()
            })
        {
            return Ok(cached);
        }
        let file = file.with_loader(loader.clone(), self.key.to_vec());
        self.local.replace(file.downgrade());
        Ok(file)
    }
}
impl dw::RemoteFace for Reference {
    fn source(&self) -> &Rc<dw::RemoteFont> {
        &self.record.font
    }
    fn downloads(&self) -> &dw::FontDownloads {
        &self.queue
    }
    fn face(&self) -> dw::Result<dw::FontFace> {
        let mut face = self.record.local(&self.loader)?.face(self.index)?;
        if !self.axes.is_empty() {
            face = face.resource()?.create_face(&self.axes)?;
        }
        face.with_simulations(self.simulations)
    }
}

impl Loader {
    pub(super) fn from_loader(loader: &Rc<dyn dw::FileLoader>) -> Option<Rc<Self>> {
        (loader.clone() as Rc<dyn Any>).downcast().ok()
    }
    pub(super) fn record(&self, key: &[u8]) -> dw::Result<Rc<Record>> {
        let index =
            u32::from_le_bytes(key.try_into().map_err(|_| dw::Error::INVALID_ARGUMENT)?) as usize;
        self.records
            .borrow()
            .get(index)
            .cloned()
            .ok_or(dw::Error::INVALID_ARGUMENT)
    }
}
impl dw::FileLoader for Loader {
    fn open(&self, key: &[u8]) -> dw::Result<Rc<dyn dw::FontStream>> {
        let record = self.record(key)?;
        if record.font.locality()? == 0 {
            return Err(dw::Error::REMOTE_FONT);
        }
        Ok(record)
    }
}
impl dw::FontStream for Record {
    fn file_size(&self) -> dw::Result<u64> {
        Ok(self.font.metadata()?.size)
    }
    fn revision(&self) -> dw::Result<u64> {
        Ok(self.font.metadata()?.validator)
    }
    fn read_fragment(&self, offset: u64, len: usize) -> dw::Result<Box<dyn AsRef<[u8]> + '_>> {
        Ok(Box::new(self.font.fragment(offset, len as u64)?))
    }
}

#[derive(Default)]
pub(in super::super) struct Download {
    queue: dw::FontDownloads,
    result: Cell<Option<u32>>,
    event: RefCell<Option<Rc<dyn DwriteEvent>>>,
}

impl Download {
    pub(super) fn call(&self, host: &mut impl Host, slot: u32) -> Result<u64> {
        if slot == 3 {
            if let Some(event) = self.event.borrow().as_ref() {
                return Ok(event.handle());
            }
            let event = host.dwrite_download_event()?;
            if self.result.get().is_some() {
                event.signal();
            }
            let handle = event.handle();
            self.event.replace(Some(event));
            return Ok(handle);
        }
        match self.result.get() {
            None => Err(Error(0x8000000a)),
            Some(hr) if hr >> 31 != 0 => Err(Error(hr)),
            Some(hr) => Ok(hr.into()),
        }
    }
}

fn optional_name(host: &impl Host, address: u64) -> Result<Option<String>> {
    (address != 0)
        .then(|| fonts::name(host, address))
        .transpose()
}

impl Process {
    pub(super) fn http_loader(&mut self, host: &mut impl Host, a: Arguments<'_>) -> Result<u64> {
        let loader = Loader {
            referrer: optional_name(host, a[0])?,
            headers: optional_name(host, a[1])?,
            records: RefCell::default(),
        };
        self.canvas_output(host, a[2], Canvas::Http(Rc::new(loader)))
    }
    pub(super) fn http_call(
        &mut self,
        host: &mut impl Host,
        loader: &Rc<Loader>,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<u64> {
        if slot == 6 {
            memory::validate_output(host, a[3], memory::pointer_bytes(host))?;
            let factory = self.canvas_value(host, a[0], I::WriteFactory)?;
            let Canvas::Writing(factory, ..) = factory.as_ref() else {
                return Err(Error::INVALID_ARGUMENT);
            };
            factory.check_file_loader(&(loader.clone() as Rc<dyn dw::FileLoader>))?;
            let base = optional_name(host, a[1])?;
            let url = fonts::name(host, a[2])?;
            if url.is_empty() {
                return Err(Error::INVALID_ARGUMENT);
            }
            let font = host.dwrite_remote_font(
                base.as_deref(),
                &url,
                loader.referrer.as_deref(),
                loader.headers.as_deref(),
            )?;
            let previous = loader
                .records
                .borrow()
                .iter()
                .find(|r| Rc::ptr_eq(&r.font, &font))
                .cloned();
            if let Some(record) = previous {
                return self.canvas_output(host, a[3], Canvas::RemoteFile(loader.clone(), record));
            }
            let index =
                u32::try_from(loader.records.borrow().len()).map_err(|_| Error::OUT_OF_MEMORY)?;
            loader
                .records
                .borrow_mut()
                .try_reserve(1)
                .map_err(|_| Error::OUT_OF_MEMORY)?;
            let record = Rc::new(Record {
                font,
                key: index.to_le_bytes(),
                local: Default::default(),
            });
            self.canvas_output(
                host,
                a[3],
                Canvas::RemoteFile(loader.clone(), record.clone()),
            )?;
            loader.records.borrow_mut().push(record);
            return Ok(0);
        }
        if a.u32(1) != 4 {
            return Err(Error::INVALID_ARGUMENT);
        }
        let record = loader.record(&memory::read::<4>(host, a[0])?)?;
        let locality = record.font.locality()?;
        match slot {
            3 if locality == 0 => Err(dw::Error::REMOTE_FONT.into()),
            3 | 4 => self.canvas_output(host, a[2], Canvas::RemoteStream(record)),
            5 => memory::bytes(host, a[2], &locality.to_le_bytes()),
            _ => Err(NOT_IMPLEMENTED),
        }
    }
    pub(super) fn remote_file(
        &mut self,
        host: &mut impl Host,
        id: u64,
        loader: &Rc<Loader>,
        record: &Rc<Record>,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<u64> {
        match slot {
            3 => self.canvas.tables.reference_key(host, id, &record.key, a),
            4 => self.canvas_output(host, a[0], Canvas::Http(loader.clone())),
            5 => files::analyze(host, &record.local(loader)?, a),
            _ => Err(NOT_IMPLEMENTED),
        }
    }
    pub(super) fn remote_reference(
        &mut self,
        host: &mut impl Host,
        r: &Reference,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<u64> {
        let font = &r.record.font;
        match slot {
            18 => Ok(r.axes.len() as u64),
            19 => axes::write(host, &r.axes, a[0], a.u32(1), None),
            3 | 17 => self.canvas_output(host, a[0], Canvas::Face(r.face()?)),
            4 => self.canvas_output(
                host,
                a[1],
                Canvas::Face(r.face()?.with_simulations(a.u32(0))?),
            ),
            5 => {
                let same = self
                    .canvas_value(host, a[0], I::WriteFontFaceReference)
                    .is_ok_and(|v| {
                        let Canvas::RemoteReference(other) = v.as_ref() else {
                            return false;
                        };
                        Rc::ptr_eq(&other.record, &r.record)
                            && other.index == r.index
                            && other.simulations == r.simulations
                            && other.axes == r.axes
                    });
                Ok(same.into())
            }
            6 => Ok(r.index.into()),
            7 => Ok(r.simulations.into()),
            8 => self.canvas_output(
                host,
                a[0],
                Canvas::RemoteFile(r.loader.clone(), r.record.clone()),
            ),
            9 => Ok(font.local_size()?),
            10 => Ok(font.metadata()?.size),
            11 => memory::bytes(host, a[0], &font.metadata()?.validator.to_le_bytes()),
            12 => Ok(font.locality()?.into()),
            13..=16 => {
                let (start, size) = if slot == 16 {
                    (a[0], a[1])
                } else {
                    if slot != 13 {
                        sets::validate_units(host, a[0], a.u32(1))?;
                        if a.u32(1) == 0 {
                            return Ok(0);
                        }
                    }
                    (0, font.metadata()?.size)
                };
                r.queue.enqueue(font, start, size)?;
                Ok(0)
            }
            _ => Err(NOT_IMPLEMENTED),
        }
    }
    pub(super) fn remote_stream(
        &mut self,
        host: &mut impl Host,
        id: u64,
        record: &Record,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<u64> {
        let font = &record.font;
        match slot {
            3 => self.canvas.tables.fragment(
                host,
                id,
                font.metadata()?.validator,
                || font.fragment(a[1], a[2]),
                a,
            ),
            4 => {
                self.canvas.tables.release(host, id, a[0], false);
                Ok(0)
            }
            5 | 6 if font.locality()? == 0 => Err(dw::Error::REMOTE_FONT.into()),
            5 => memory::bytes(host, a[0], &font.metadata()?.size.to_le_bytes()),
            6 => memory::bytes(host, a[0], &font.metadata()?.validator.to_le_bytes()),
            7 => memory::bytes(host, a[0], &font.local_size()?.to_le_bytes()),
            8 => {
                let (local, size) = font.fragment_locality(a[0], a[1])?;
                analysis::publish(
                    host,
                    [
                        (a[2], &u32::from(local).to_le_bytes()),
                        (a[3], &size.to_le_bytes()),
                    ],
                )
            }
            9 => Ok(font.locality()?.into()),
            10 => {
                memory::validate_output(host, a[3], memory::pointer_bytes(host))?;
                memory::read::<16>(host, a[0])?;
                let count = a.u32(2) as usize;
                if count > 65536 {
                    return Err(dw::Error::TOO_MANY_DOWNLOADS.into());
                }
                let result = Rc::new(Download::default());
                if count != 0 {
                    let fragments = memory::read_vec(host, a[1], count * 16)?;
                    for fragment in fragments.chunks_exact(16) {
                        let start = u64::from_le_bytes(fragment[..8].try_into().unwrap());
                        let size = u64::from_le_bytes(fragment[8..].try_into().unwrap());
                        result.queue.enqueue(font, start, size)?;
                    }
                }
                let weak = Rc::downgrade(&result);
                result.queue.begin(move |hr| {
                    if let Some(download) = weak.upgrade() {
                        download.result.set(Some(hr));
                        let event = download.event.borrow().clone();
                        if let Some(event) = event {
                            event.signal();
                        }
                    }
                })?;
                if let Some(hr) = result.result.get() {
                    self.output_optional(host, a[3], None, I::WriteAsyncResult)?;
                    return if hr >> 31 == 0 { Ok(0) } else { Err(Error(hr)) };
                }
                self.canvas_output(host, a[3], Canvas::Async(result))
            }
            _ => Err(NOT_IMPLEMENTED),
        }
    }
}
