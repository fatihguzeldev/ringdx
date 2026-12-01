use super::{
    DirectDraw, Error, PointerWidth, Surface,
    descriptor::{self, Layout, put, word},
};
use descriptor::{
    BACKS, CAPS, DEST_KEY, FORMAT, HEIGHT, LEGACY_Z, LPSURFACE, MIPS, PITCH, SRC_KEY, WIDTH,
};

fn matches_filter(l: Layout, request: &[u8], provided: &[u8]) -> bool {
    let flags = word(request, 4);
    let provided_flags = word(provided, 4);
    if flags & !provided_flags != 0 {
        return false;
    }
    let pointer_size = if l.pixel == 80 { 8 } else { 4 };
    let fields = [
        (WIDTH, 12, 4),
        (HEIGHT, 8, 4),
        (PITCH, 16, 4),
        (BACKS, 20, 4),
        (MIPS | LEGACY_Z, 24, 4),
        (CAPS, l.pixel + 32, if l.extended { 16 } else { 4 }),
        (SRC_KEY, l.pixel - 8, 8),
        (DEST_KEY, l.pixel - 24, 8),
        (
            LPSURFACE,
            if pointer_size == 8 { 40 } else { 36 },
            pointer_size,
        ),
    ];
    if fields
        .into_iter()
        .any(|(f, at, len)| flags & f != 0 && request[at..at + len] != provided[at..at + len])
    {
        return false;
    }
    flags & FORMAT == 0
        || descriptor::decode_format(&request[l.pixel..])
            .is_ok_and(|f| Ok(f) == descriptor::decode_format(&provided[l.pixel..]))
}

fn with_descriptor(
    surface: Surface,
    p: PointerWidth,
    transfer: bool,
    visit: &mut impl FnMut(Option<Surface>, &[u8]) -> bool,
) -> Result<bool, Error> {
    let l = Layout::new(surface.version(), p);
    let mut buffer = [0; 136];
    let bytes = &mut buffer[..l.size];
    put(bytes, 0, l.size as u32);
    surface.write_descriptor(p, bytes)?;
    Ok(visit(transfer.then_some(surface), bytes))
}
impl DirectDraw {
    /// Existing callbacks own a surface reference. A CANBECREATED callback
    /// receives a null interface and the descriptor of a temporary allocation.
    pub fn enum_surfaces(
        &self,
        flags: u32,
        pointers: PointerWidth,
        request: Option<&[u8]>,
        mut visit: impl FnMut(Option<Surface>, &[u8]) -> bool,
    ) -> Result<(), Error> {
        const ALL: u32 = 1;
        const MATCH: u32 = 2;
        const NOMATCH: u32 = 4;
        const CAN_CREATE: u32 = 8;
        const EXISTS: u32 = 16;
        let mode = flags & 7;
        let search = flags & (EXISTS | CAN_CREATE);
        if flags & !31 != 0
            || !matches!(mode, ALL | MATCH | NOMATCH)
            || !matches!(search, EXISTS | CAN_CREATE)
            || search == CAN_CREATE && mode != MATCH
            || mode != ALL && request.is_none()
        {
            return Err(Error::InvalidParams);
        }
        let l = Layout::new(self.version(), pointers);
        let request = request.map(|s| l.checked(s)).transpose()?;
        if search == CAN_CREATE {
            let request = request.unwrap();
            let mut input = request.to_vec();
            let base = word(&input, 4);
            if let Ok(s) = self.create_surface_from_bytes(pointers, &input) {
                with_descriptor(s, pointers, false, &mut visit)?;
            } else if base & (WIDTH | HEIGHT) != WIDTH | HEIGHT {
                for m in self.display_modes() {
                    if base & WIDTH != 0 && word(request, 12) != m.width
                        || base & HEIGHT != 0 && word(request, 8) != m.height
                    {
                        continue;
                    }
                    put(&mut input, 4, base | WIDTH | HEIGHT);
                    put(&mut input, 12, m.width);
                    put(&mut input, 8, m.height);
                    if let Ok(s) = self.create_surface_from_bytes(pointers, &input) {
                        with_descriptor(s, pointers, false, &mut visit)?;
                        break;
                    }
                }
            }
            return Ok(());
        }
        for surface in self.live_surfaces() {
            let keep = with_descriptor(surface, pointers, true, &mut |surface, bytes| {
                if mode == ALL || (mode == MATCH) == matches_filter(l, request.unwrap(), bytes) {
                    visit(surface, bytes)
                } else {
                    true
                }
            })?;
            if !keep {
                break;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::directdraw::{CooperativeLevel, SurfaceDesc, Version};
    use crate::graphics::PixelFormat;

    #[test]
    fn existing_and_creatable_callbacks_transfer_different_references() {
        for (version, p, expected) in [
            (Version::V2, PointerWidth::Bits32, 108),
            (Version::V4, PointerWidth::Bits64, 136),
        ] {
            let dd = DirectDraw::new(version);
            dd.set_cooperative_level(CooperativeLevel::Normal { window: None })
                .unwrap();
            let layout = Layout::new(version, p);
            let mut request = vec![0; expected];
            put(&mut request, 0, expected as u32);
            put(&mut request, 4, WIDTH | HEIGHT | CAPS);
            put(&mut request, 8, 2);
            put(&mut request, 12, 3);
            put(&mut request, layout.pixel + 32, 0x840);
            let mut called = 0;
            dd.enum_surfaces(8 | 2, p, Some(&request), |surface, desc| {
                assert!(surface.is_none());
                assert_eq!(desc.len(), expected);
                assert_eq!(word(desc, 12), 3);
                called += 1;
                false
            })
            .unwrap();
            assert_eq!(called, 1);
            let create = |w| {
                dd.create_surface(SurfaceDesc {
                    system_memory: true,
                    ..SurfaceDesc::offscreen(w, 2, PixelFormat::Argb8888)
                })
                .unwrap()
            };
            let first = create(3);
            let other = create(4);
            let mut retained = None;
            dd.enum_surfaces(16 | 2, p, Some(&request), |surface, _| {
                retained = surface;
                let _reentrant = create(5);
                false
            })
            .unwrap();
            drop(first);
            assert_eq!(retained.unwrap().descriptor().width, 3);
            let mut ids = vec![];
            dd.enum_surfaces(16 | 4, p, Some(&request), |s, _| {
                ids.push(s.unwrap().id());
                true
            })
            .unwrap();
            assert_eq!(ids, [other.id()]);
            assert_eq!(
                dd.enum_surfaces(8 | 1, p, None, |_, _| panic!()),
                Err(Error::InvalidParams)
            );
        }
    }
    #[test]
    fn attachments_follow_one_successor_and_survive_callback_detachment() {
        let dd = DirectDraw::new(Version::V7);
        dd.set_cooperative_level(CooperativeLevel::Exclusive { window: 1 })
            .unwrap();
        let front = dd
            .create_surface(SurfaceDesc::flip_chain(8, 8, PixelFormat::Argb8888, 2))
            .unwrap();
        let first = front.back_buffer(0).unwrap();
        let second = front.back_buffer(1).unwrap();
        let depth = dd
            .create_surface(SurfaceDesc::depth(8, 8, PixelFormat::Z16))
            .unwrap();
        front.attach_depth(&depth).unwrap();
        let mut from_front = vec![];
        front
            .enumerate_attachments(|s| {
                if from_front.is_empty() {
                    front.detach_depth().unwrap();
                }
                from_front.push(s.id());
                true
            })
            .unwrap();
        assert_eq!(from_front, [first.id(), depth.id()]);
        for (from, to) in [(first, second.clone()), (second, front)] {
            let mut seen = vec![];
            from.enumerate_attachments(|s| {
                seen.push(s.id());
                true
            })
            .unwrap();
            assert_eq!(seen, [to.id()]);
        }
    }
}
