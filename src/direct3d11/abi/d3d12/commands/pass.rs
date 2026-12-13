//! Capture descriptor handles, clear values and nested parameter arrays
//! synchronously. No guest pointer survives BeginRenderPass.
use super::*;
use api::pass::{Access, Begin, End, Local};

fn local_access(kind: u32, data: &[u8]) -> Result<Local> {
    let area = [memory::at_u32(data, 0), memory::at_u32(data, 4)];
    match kind {
        4 if area == [0, 0] => Ok(Local::Render),
        5 => Ok(Local::Srv(area)),
        6 => Ok(Local::Uav(area)),
        _ => Err(Error::INVALID_ARGUMENT),
    }
}

impl Process {
    fn pass_resolve12(&self, h: &impl Host, desc: &[u8]) -> Result<api::pass::Resolve> {
        use crate::graphics::{Rect, modern::ResolveMode};
        use api::pass::{Region, Resolve};
        let width = memory::pointer_bytes(h);
        let word = |i| memory::at_u32(desc, width * i);
        let pointer = |i| memory::at_pointer(h, desc, width * i);
        let texture = |i| match self.explicit_object(h, pointer(i), Interface::Resource12)? {
            Object::Texture(t) => Ok(t),
            _ => Err(Error::INVALID_ARGUMENT),
        };
        let source = texture(0)?;
        let dest = texture(1)?;
        let count = word(2);
        if count == 0 || count > source.subresource_count() {
            return Err(Error::INVALID_ARGUMENT);
        }
        let data = memory::read_vec(h, pointer(3), count as usize * 32)?;
        let mut regions = Vec::with_capacity(count as usize);
        for bytes in data.chunks_exact(32) {
            let value = |i| memory::at_u32(bytes, i);
            regions.push(Region {
                source: value(0),
                dest: value(4),
                origin: [value(8), value(12)],
                rect: Rect {
                    left: value(16),
                    top: value(20),
                    right: value(24),
                    bottom: value(28),
                },
            });
        }
        let mode = match memory::at_u32(desc, width * 4 + 4) {
            1 => ResolveMode::Min,
            2 => ResolveMode::Max,
            3 => ResolveMode::Average,
            _ => return Err(Error::INVALID_ARGUMENT),
        };
        Ok(Resolve {
            source,
            dest,
            regions,
            format: word(4),
            mode,
            preserve: memory::at_u32(desc, width * 4 + 8) != 0,
        })
    }

    fn access(&self, h: &impl Host, begin: &[u8], end: &[u8]) -> Result<Access> {
        let begin = match memory::at_u32(begin, 0) {
            0 => Begin::Discard,
            1 => Begin::Preserve,
            2 => Begin::Clear(
                memory::at_u32(begin, 4),
                std::array::from_fn(|i| memory::at_u32(begin, 8 + i * 4)),
            ),
            3 => Begin::NoAccess,
            kind @ 4..=6 => Begin::Local(local_access(kind, &begin[4..])?),
            _ => return Err(Error::INVALID_ARGUMENT),
        };
        let end = match memory::at_u32(end, 0) {
            0 => End::Discard,
            1 => End::Preserve,
            3 => End::NoAccess,
            2 => End::Resolve(Box::new(
                self.pass_resolve12(h, &end[memory::pointer_bytes(h)..])?,
            )),
            kind @ 4..=6 => End::Local(local_access(kind, &end[memory::pointer_bytes(h)..])?),
            _ => return Err(Error::INVALID_ARGUMENT),
        };
        Ok(Access { begin, end })
    }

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
                colors.push((target, self.access(h, &desc[width..], &desc[width + 24..])?));
            }
        }
        let depth = if a[2] != 0 {
            let desc = memory::read_vec(h, a[2], width + 48 + ending * 2)?;
            let target = self.depth_target12(memory::at_pointer(h, &desc, 0))?;
            let z = self.access(h, &desc[width..], &desc[width + 48..])?;
            let s = self.access(h, &desc[width + 24..], &desc[width + 48 + ending..])?;
            Some((target, [z, s]))
        } else {
            None
        };
        Ok(list.begin_pass(a.u32(3), colors, depth)?)
    }
}
