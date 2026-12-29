use super::*;
use xfile::{Selection, Source};

fn pointer(h: &impl Host, p: u64) -> Result<(u64, u64)> {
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

pub(super) fn frame(
    h: &mut impl Host,
    f: &Frame,
    source: u64,
    object: u64,
    flags: u32,
) -> Result<()> {
    let name;
    let selection = match flags & 0xf0 {
        0 if object == 0 => Selection::All,
        16 => {
            name = string(h, object)?;
            Selection::Name(&name)
        }
        32 => Selection::Position(u32::from_le_bytes(read(h, object)?) as usize),
        64 => Selection::Guid(read_iid(h, object)?),
        128 if object == 0 => Selection::First,
        _ => return Err(Error::BAD_VALUE),
    };
    if flags & !0x3ff != 0 || flags & 0x300 == 0x300 {
        return Err(Error::BAD_VALUE);
    }
    let (file, bytes, mut stream);
    let request = match flags & 15 {
        0 => {
            file = string(h, source)?;
            Source::File(&file)
        }
        1 if source != 0 => Source::Resource(source),
        2 => {
            bytes = memory(h, source)?;
            Source::Memory(&bytes)
        }
        4 if source != 0 => {
            stream = h.stream(source)?;
            Source::Stream(stream.as_mut())
        }
        8 => return Err(Error::NO_INTERNET),
        _ => return Err(Error::BAD_VALUE),
    };
    let loaded = f.factory().load(request, selection, flags, h)?;
    if !loaded.animations.is_empty() && loaded.selected.len() == loaded.animations.len() {
        return Err(Error::BAD_TYPE);
    }
    f.adopt_loaded(loaded.root)
}
