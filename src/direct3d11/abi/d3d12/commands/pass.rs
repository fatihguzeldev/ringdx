//! Capture descriptor handles, clear values and nested parameter arrays
//! synchronously. No guest pointer survives BeginRenderPass.
use super::*;
use api::pass::{Access, Begin, End};

fn access(begin: &[u8], end: &[u8]) -> Result<Access> {
    let begin = match memory::at_u32(begin, 0) {
        0 => Begin::Discard,
        1 => Begin::Preserve,
        2 => Begin::Clear(
            memory::at_u32(begin, 4),
            std::array::from_fn(|i| memory::at_u32(begin, 8 + i * 4)),
        ),
        3 => Begin::NoAccess,
        4..=6 => return Err(Error::UNSUPPORTED),
        _ => return Err(Error::INVALID_ARGUMENT),
    };
    let end = match memory::at_u32(end, 0) {
        0 => End::Discard,
        1 => End::Preserve,
        3 => End::NoAccess,
        2 | 4..=6 => return Err(Error::UNSUPPORTED),
        _ => return Err(Error::INVALID_ARGUMENT),
    };
    Ok(Access { begin, end })
}

impl Process {
    pub(super) fn begin_pass12(
        &self,
        h: &impl Host,
        list: &mut api::CommandList,
        a: Arguments<'_>,
    ) -> Result<()> {
        let count = a.u32(0) as usize;
        if count > 8 {
            return Err(Error::INVALID_ARGUMENT);
        }
        let width = memory::pointer_bytes(h);
        let ending = if width == 8 { 56 } else { 32 };
        let stride = width + 24 + ending;
        let mut colors = Vec::with_capacity(count);
        if count != 0 {
            let data = memory::read_vec(h, a[1], count * stride)?;
            for desc in data.chunks_exact(stride) {
                let target = self.render_target12(memory::at_pointer(h, desc, 0))?;
                colors.push((target, access(&desc[width..], &desc[width + 24..])?));
            }
        }
        let depth = if a[2] != 0 {
            let desc = memory::read_vec(h, a[2], width + 48 + ending * 2)?;
            let target = self.depth_target12(memory::at_pointer(h, &desc, 0))?;
            let z = access(&desc[width..], &desc[width + 48..])?;
            let s = access(&desc[width + 24..], &desc[width + 48 + ending..])?;
            Some((target, [z, s]))
        } else {
            None
        };
        Ok(list.begin_pass(a.u32(3), colors, depth)?)
    }
}
