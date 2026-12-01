use super::*;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum CubeFace {
    PositiveX = 0x400,
    NegativeX = 0x800,
    PositiveY = 0x1000,
    NegativeY = 0x2000,
    PositiveZ = 0x4000,
    NegativeZ = 0x8000,
}
impl CubeFace {
    pub const ALL: [Self; 6] = [
        Self::PositiveX,
        Self::NegativeX,
        Self::PositiveY,
        Self::NegativeY,
        Self::PositiveZ,
        Self::NegativeZ,
    ];
    pub const ALL_CAPS: u32 = 0xfc00;
    pub const fn caps(self) -> u32 {
        self as u32
    }
}

pub(super) struct Cube {
    // These internal handles precede publication and do not retain the group.
    // Every public face or mip view pins this group and all its allocations.
    pub(super) faces: Vec<Surface>,
}

impl SurfaceDesc {
    pub fn cube_texture(size: u32, format: PixelFormat, faces: u32) -> Self {
        Self {
            cube_faces: Some(faces),
            ..Self::texture(size, size, format)
        }
    }
}

impl Surface {
    pub(super) fn create_cube(dd: &DirectDraw, desc: SurfaceDesc) -> Result<Self, Error> {
        let mut faces = Vec::new();
        let mut created = Vec::new();
        for face in CubeFace::ALL {
            if desc.cube_faces.unwrap_or_default() & face.caps() == 0 {
                continue;
            }
            let face_desc = SurfaceDesc {
                cube_faces: Some(face.caps()),
                ..desc
            };
            let face = Self::record(
                dd,
                face_desc,
                Storage::new(Self::allocate(dd, face_desc)?),
                if faces.is_empty() {
                    Attachment::Root
                } else {
                    Attachment::CubeFace
                },
            )?;
            created.push(Rc::downgrade(&face.inner));
            Self::create_mips(dd, &face, face_desc, &mut created)?;
            faces.push(face);
        }
        let group = Rc::new(Cube { faces });
        let root = group.faces.first().ok_or(Error::InvalidParams)?;
        for record in &created {
            if let Some(member) = record.upgrade() {
                let _ = member.cube.set(Rc::downgrade(&group));
            }
        }
        Self::publish(dd, desc, created);
        Ok(root.query_interface(dd.surface_version()))
    }
    pub fn cube_face_kind(&self) -> Option<CubeFace> {
        CubeFace::ALL
            .into_iter()
            .find(|&face| Some(face.caps()) == self.descriptor().cube_faces)
    }
    pub fn cube_faces(&self) -> impl Iterator<Item = (CubeFace, Surface)> + '_ {
        self.cube
            .iter()
            .flat_map(|group| &group.faces)
            .filter_map(|s| Some((s.cube_face_kind()?, s.query_interface(self.version()))))
    }
    pub fn cube_face(&self, face: CubeFace) -> Result<Self, Error> {
        let group = self.cube.as_ref().ok_or(Error::InvalidSurfaceType)?;
        group
            .faces
            .iter()
            .find(|s| s.cube_face_kind() == Some(face))
            .map(|s| s.query_interface(self.version()))
            .ok_or(Error::NotFound)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::directdraw::descriptor::{Layout, put, word};

    fn device(version: Version, budget: u64) -> DirectDraw {
        let mode = DisplayMode::new(640, 480, 32, 60);
        let dd = DirectDraw::with_modes(version, mode, vec![mode], budget).unwrap();
        dd.set_cooperative_level(CooperativeLevel::Normal { window: None })
            .unwrap();
        dd
    }

    #[test]
    fn managed_flags_govern_resource_lod_and_surface_priority() {
        let dd = device(Version::V7, 1 << 20);
        let layout = Layout::new(Version::V7, PointerWidth::Bits32);
        let mut raw = vec![0; layout.size];
        for (at, value) in [
            (0, layout.size as u32),
            (4, 7),
            (8, 8),
            (12, 8),
            (layout.pixel + 32, 0x401008),
        ] {
            put(&mut raw, at, value);
        }
        let faces = CubeFace::PositiveX.caps() | CubeFace::NegativeZ.caps();
        for manager in [0x10, 0x20000] {
            put(&mut raw, layout.pixel + 36, 0x200 | faces | manager);
            let texture = dd
                .create_surface_from_bytes(PointerWidth::Bits32, &raw)
                .unwrap();
            let sibling = texture.cube_face(CubeFace::NegativeZ).unwrap();
            let leaf = sibling.mip_level(3).unwrap();
            assert_eq!(texture.priority(), Ok(0));
            texture.set_priority(77).unwrap();
            assert_eq!(texture.priority(), Ok(77));
            assert_eq!(sibling.priority(), Err(Error::InvalidParams));
            assert_eq!(leaf.priority(), Err(Error::InvalidParams));
            let mut out = raw.clone();
            leaf.write_descriptor(PointerWidth::Bits32, &mut out)
                .unwrap();
            assert_eq!(
                word(&out, layout.pixel + 36),
                0x10000 | 0x200 | CubeFace::NegativeZ.caps() | manager
            );
            assert_eq!(word(&out, layout.pixel + 32) & (0x800 | 0x4000), 0x800);
            if manager == 0x10 {
                assert_eq!(leaf.lod(), Ok(0));
                leaf.set_lod(u32::MAX).unwrap();
                assert_eq!(texture.lod(), Ok(3));
                assert_eq!(sibling.lod(), Ok(3));
            } else {
                assert_eq!(texture.set_lod(1), Err(Error::InvalidObject));
                assert_eq!(leaf.lod(), Err(Error::InvalidObject));
            }
        }
        for placement in [0x800, 0x4000] {
            put(&mut raw, layout.pixel + 32, 0x401008 | placement);
            assert!(matches!(
                dd.create_surface_from_bytes(PointerWidth::Bits32, &raw),
                Err(Error::InvalidCaps)
            ));
        }
        let s = dd
            .create_surface(SurfaceDesc::offscreen(2, 2, PixelFormat::Xrgb8888))
            .unwrap();
        assert_eq!(s.priority(), Err(Error::InvalidObject));
        assert_eq!(s.set_lod(0), Err(Error::InvalidObject));
    }
    #[test]
    fn cube_face_and_mipmap_descriptors_match_the_native_attachment_tree() {
        let dd = device(Version::V7, 1 << 20);
        const CUBE: u32 = 0x200;
        const CAPS: u32 = 1 | 2 | 4 | 0x1000;
        const TEXTURE: u32 = 0x1000;
        const COMPLEX: u32 = 8;
        const MIP: u32 = 0x400000;
        const SYSTEM: u32 = 0x800;
        for version in [Version::V4, Version::V7] {
            let dd = dd.query_interface(version);
            for p in [PointerWidth::Bits32, PointerWidth::Bits64] {
                let layout = Layout::new(version, p);
                let mut raw = vec![0; layout.size];
                put(&mut raw, 0, layout.size as u32);
                put(&mut raw, 4, CAPS);
                put(&mut raw, 8, 8);
                put(&mut raw, 12, 8);
                put(&mut raw, layout.pixel, 32);
                put(&mut raw, layout.pixel + 4, 0x60);
                put(&mut raw, layout.pixel + 12, 8);
                put(
                    &mut raw,
                    layout.pixel + 32,
                    TEXTURE | COMPLEX | MIP | SYSTEM,
                );
                put(&mut raw, layout.pixel + 36, CUBE | CubeFace::ALL_CAPS);
                let root = dd.create_surface_from_bytes(p, &raw).unwrap();
                let native = |s: &Surface| {
                    let mut out = vec![0xa5; layout.size + 4];
                    put(&mut out, 0, layout.size as u32);
                    s.write_descriptor(p, &mut out).unwrap();
                    assert_eq!(&out[layout.size..], &[0xa5; 4]);
                    (
                        word(&out, 8),
                        word(&out, 24),
                        word(&out, layout.pixel + 32),
                        word(&out, layout.pixel + 36),
                    )
                };
                assert_eq!(
                    native(&root),
                    (8, 4, TEXTURE | COMPLEX | MIP | SYSTEM, CUBE | 0x400)
                );
                let mut children = vec![];
                root.enumerate_attachments(|s| {
                    children.push(native(&s));
                    true
                })
                .unwrap();
                let faces: Vec<_> = children.iter().map(|&(_, _, _, f)| f).collect();
                assert_eq!(faces, [0x8200, 0x4200, 0x2200, 0x1200, 0xa00, 0x10600]);
                assert_eq!(
                    children[5],
                    (4, 3, TEXTURE | COMPLEX | MIP | SYSTEM, 0x10600)
                );
                let mut caps = [0u8; 16];
                put(&mut caps, 0, TEXTURE);
                put(&mut caps, 4, CUBE | CubeFace::NegativeX.caps());
                let neg = root.attached_surface(&caps).unwrap();
                assert_eq!(neg.id(), root.cube_face(CubeFace::NegativeX).unwrap().id());
                assert!(!neg.is_mip_sublevel());
                let leaf = neg.mip_level(3).unwrap();
                assert_eq!(
                    native(&leaf),
                    (1, 1, TEXTURE | COMPLEX | MIP | SYSTEM, 0x10a00)
                );
                put(&mut caps, 4, CUBE);
                assert!(matches!(root.attached_surface(&caps), Err(Error::NotFound)));
                if version == Version::V7 {
                    assert_eq!(leaf.set_palette(None), Err(Error::NotOnMipSublevel));
                    assert_eq!(
                        leaf.set_color_key(true, Some((2, 2))),
                        Err(Error::NotOnMipSublevel)
                    );
                }
                for (caps2, expected) in [
                    (CUBE, Error::InvalidParams),
                    (CubeFace::PositiveY.caps(), Error::InvalidCaps),
                ] {
                    put(&mut raw, layout.pixel + 36, caps2);
                    assert!(matches!(dd.create_surface_from_bytes(p,&raw),Err(e) if e == expected));
                }
            }
        }
    }

    #[test]
    fn partial_cube_owns_all_faces_and_releases_failed_or_retired_allocations() {
        let dd = device(Version::V7, 600);
        let mask =
            CubeFace::NegativeX.caps() | CubeFace::PositiveZ.caps() | CubeFace::NegativeZ.caps();
        let desc = SurfaceDesc {
            mip_levels: 4,
            ..SurfaceDesc::cube_texture(8, PixelFormat::Rgb565, mask)
        };
        let root = dd.create_surface(desc).unwrap();
        assert_eq!(root.cube_face_kind(), Some(CubeFace::NegativeX));
        assert!(matches!(
            root.cube_face(CubeFace::PositiveX),
            Err(Error::NotFound)
        ));
        assert_eq!(dd.available_video_memory().1, 84);
        let z = root.cube_face(CubeFace::PositiveZ).unwrap();
        let level = z.mip_level(1).unwrap();
        let old = level.backing_image().unwrap();
        level.lose();
        root.restore().unwrap();
        assert_ne!(level.backing_image().unwrap().id(), old.id());
        assert_eq!(dd.available_video_memory().1, 52);
        drop(old);
        drop(root);
        drop(z);
        // A retained sublevel still names the original cube and keeps every face alive.
        assert_eq!(dd.available_video_memory().1, 84);
        assert_eq!(
            level
                .cube_face(CubeFace::NegativeZ)
                .unwrap()
                .descriptor()
                .width,
            8
        );
        let mut count = 0;
        dd.enumerate_surfaces(|_| {
            count += 1;
            true
        });
        assert_eq!(count, 12);
        drop(level);
        assert_eq!(dd.available_video_memory().1, 600);
        let insufficient = device(Version::V4, 515);
        assert!(matches!(
            insufficient.create_surface(desc),
            Err(Error::OutOfVideoMemory)
        ));
        assert_eq!(insufficient.available_video_memory().1, 515);
        insufficient.enumerate_surfaces(|_| panic!("published partial cube"));
        assert!(matches!(
            device(Version::V2, 4096).create_surface(desc),
            Err(Error::InvalidCaps)
        ));
    }
}
