use super::*;
use xfile::{Selection, Source};

pub(super) fn pointer(h: &impl Host, p: u64) -> Result<(u64, u64)> {
    match h.pointer_width() {
        PointerWidth::Bits32 => Ok((u32::from_le_bytes(read(h, p)?) as u64, 4)),
        PointerWidth::Bits64 => Ok((u64::from_le_bytes(read(h, p)?), 8)),
    }
}

pub(super) fn memory(h: &impl Host, p: u64) -> Result<Vec<u8>> {
    let (base, w) = pointer(h, p)?;
    let len = u32::from_le_bytes(read(h, p.checked_add(w).ok_or(POINTER)?)?) as usize;
    if base == 0 || len == 0 || len > xfile::MAX_BYTES {
        return Err(Error::BAD_FILE);
    }
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(len)?;
    bytes.resize(len, 0);
    h.read(base, &mut bytes)?;
    Ok(bytes)
}

pub(super) enum Selector {
    Name(String),
    Other(Selection<'static>),
}
impl Selector {
    pub fn read(h: &impl Host, object: u64, flags: u32) -> Result<Self> {
        if flags & !0x3ff != 0 || flags & 0x300 == 0x300 {
            return Err(Error::BAD_VALUE);
        }
        Ok(Self::Other(match flags & 0xf0 {
            0 if object == 0 => Selection::All,
            16 => return Ok(Self::Name(string(h, object)?)),
            32 => Selection::Position(u32::from_le_bytes(read(h, object)?) as usize),
            64 => Selection::Guid(read_iid(h, object)?),
            128 if object == 0 => Selection::First,
            _ => return Err(Error::BAD_VALUE),
        }))
    }
    pub fn selection(&self) -> Selection<'_> {
        match self {
            Self::Name(name) => Selection::Name(name),
            Self::Other(s) => *s,
        }
    }
}

pub(super) fn reader(h: &mut impl Host, source: u64, flags: u32) -> Result<Box<dyn std::io::Read>> {
    match flags & 15 {
        0 => h.open(Source::File(&string(h, source)?)),
        1 if source != 0 => h.open(Source::Resource(source)),
        2 => Ok(Box::new(std::io::Cursor::new(memory(h, source)?))),
        4 if source != 0 => h.stream(source),
        8 => Err(Error::NO_INTERNET),
        _ => Err(Error::BAD_VALUE),
    }
}

#[derive(Clone, Copy)]
pub(super) struct Callback {
    callback: u64,
    context: u64,
    version: Version,
}
impl Callback {
    pub fn new(callback: u64, context: u64, version: Version) -> Self {
        Self {
            callback,
            context,
            version: if version == Version::V3 {
                Version::V3
            } else {
                Version::V1
            },
        }
    }
    pub fn files<'a>(
        &self,
        process: &'a Process,
        host: &'a mut impl Host,
        factory: &'a Factory,
    ) -> impl xfile::Files + 'a {
        Files {
            process,
            host,
            factory,
            callback: *self,
        }
    }
}
struct Files<'a, H> {
    process: &'a Process,
    host: &'a mut H,
    factory: &'a Factory,
    callback: Callback,
}
impl<H: Host> xfile::Files for Files<'_, H> {
    fn texture(&mut self, name: &str) -> Result<Pixels> {
        let Callback {
            callback,
            context,
            version,
        } = self.callback;
        if callback == 0 {
            return self.host.texture(name);
        }
        self.process
            .texture_pixels(self.host, self.factory, callback, context, name, version)
    }
}

impl Process {
    pub(super) fn texture_pixels(
        &self,
        h: &mut impl Host,
        factory: &Factory,
        callback: u64,
        context: u64,
        name: &str,
        version: Version,
    ) -> Result<Pixels> {
        let pointer = h.load_texture_callback(callback, context, name, version)?;
        let (view, lease) = self.lookup(h, pointer)?;
        let result = (|| {
            if view.class != Class::Texture || view.version != version {
                return Err(Error::BAD_TYPE);
            }
            let texture: Texture = lease.typed()?;
            factory.owns(&texture)?;
            texture.pixels()
        })();
        self.release(h, view.object)?;
        result
    }

    pub(super) fn load_frame(
        &self,
        h: &mut impl Host,
        f: &Frame,
        source: u64,
        object: u64,
        flags: u32,
        callback: Callback,
    ) -> Result<()> {
        let selection = Selector::read(h, object, flags)?;
        let mut stream = reader(h, source, flags)?;
        let factory = f.factory();
        let loaded = factory.load(
            Source::Stream(stream.as_mut()),
            selection.selection(),
            (flags & !15) | 4,
            &mut callback.files(self, h, &factory),
        )?;
        if !loaded.animations.is_empty() && loaded.selected.len() == loaded.animations.len() {
            return Err(Error::BAD_TYPE);
        }
        f.adopt_loaded(loaded.root)
    }
}
