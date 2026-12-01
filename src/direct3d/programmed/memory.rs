use super::{resources::Handle, *};
use crate::{
    directdraw::SurfaceMemory,
    graphics::{Image, PixelFormat, PointerWidth, Rect, Renderer},
};
use std::rc::Rc;

#[derive(Clone, Copy)]
pub struct TextureCreate {
    pub width: u32,
    pub height: u32,
    pub levels: u32,
    pub format: PixelFormat,
    pub usage: Usage,
    pub pool: Pool,
}
impl Device {
    /// Decoded CreateTexture. The handle value is a process pointer only in the one-level SYSTEMMEM form.
    pub fn create_texture_with_handle(
        &mut self,
        desc: TextureCreate,
        handle: Option<&mut u64>,
        pointers: PointerWidth,
        registry: &mut SharedResources,
        map: impl FnOnce(SurfaceMemory) -> Result<Image>,
    ) -> Result<Texture> {
        let Some(handle) = handle else {
            return self.create_texture(
                TextureKind::Texture2D,
                desc.width,
                desc.height,
                1,
                desc.levels,
                desc.format,
                desc.usage,
                desc.pool,
            );
        };
        if self.version() == Version::D3d8 || desc.width == 0 || desc.height == 0 {
            return Err(Error::INVALID_CALL);
        }
        let max_address = if pointers == PointerWidth::Bits32 {
            u64::from(u32::MAX)
        } else {
            u64::MAX
        };
        if *handle > max_address {
            return Err(Error::INVALID_CALL);
        }
        self.factory()
            .limits()
            .check_extent(TextureKind::Texture2D, desc.width, desc.height, 1)?;
        match desc.pool {
            Pool::SystemMemory => {
                if desc.levels != 1 || desc.usage.0 != 0 || desc.format.is_depth() {
                    return Err(Error::INVALID_CALL);
                }
                let pitch = desc
                    .width
                    .checked_mul(desc.format.bytes_per_pixel())
                    .ok_or(Error::INVALID_CALL)?;
                let span = u64::from(pitch) * u64::from(desc.height);
                if *handle == 0 || span - 1 > max_address - *handle {
                    return Err(Error::INVALID_CALL);
                }
                let request = SurfaceMemory {
                    address: *handle,
                    byte_len: usize::try_from(span).map_err(|_| Error::INVALID_CALL)?,
                    width: desc.width,
                    height: desc.height,
                    format: desc.format,
                    pitch,
                };
                let image = map(request)?;
                if image.width() != desc.width
                    || image.height() != desc.height
                    || image.format() != desc.format
                    || image.pitch() != pitch
                    || image.leased()
                {
                    return Err(Error::INVALID_CALL);
                }
                let h = self.new_handle(Pool::SystemMemory)?;
                Ok(texture_for_image(h, image, true, desc.usage))
            }
            Pool::Default => {
                let s = SharedTextureCreate {
                    kind: TextureKind::Texture2D,
                    width: desc.width,
                    height: desc.height,
                    depth: 1,
                    levels: desc.levels,
                    format: desc.format,
                    usage: desc.usage,
                };
                let mut value = *handle;
                let texture = self.create_shared_texture(registry, s, Some(&mut value))?;
                if value > max_address {
                    return Err(Error::OUT_OF_MEMORY);
                }
                *handle = value;
                Ok(texture)
            }
            _ => Err(Error::INVALID_CALL),
        }
    }
}
pub(super) fn texture_for_image(
    handle: Handle,
    image: Image,
    lockable: bool,
    usage: Usage,
) -> Texture {
    let surface = Surface {
        discardable: false,
        dirty: super::dirty::DirtyRegion::full(image.width(), image.height()),
        parent: None,
        handle: handle.reference(false),
        image,
        kind: SurfaceKind::Texture,
        usage,
        lockable,
    };
    Texture {
        handle: handle.reference(true),
        kind: TextureKind::Texture2D,
        usage,
        levels: Rc::from([vec![surface]]),
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum Residency {
    GpuAccessible = 0,
    SharedMemory = 0x08760876,
}
#[derive(Clone, Copy)]
pub enum ResourceRef<'a> {
    Mono(&'a mono::MonoSurface),
    Buffer(&'a Buffer),
    Surface(&'a Surface),
    Texture(&'a Texture),
}
impl Device {
    pub fn check_resource_residency(
        &self,
        renderer: &impl Renderer,
        resources: &[ResourceRef<'_>],
    ) -> Result<Residency> {
        if self.version() != Version::D3d9Ex || resources.len() > u16::MAX as usize {
            return Err(Error::INVALID_CALL);
        }
        self.live()?;
        let mut result = Residency::GpuAccessible;
        for resource in resources {
            let accessible = match resource {
                ResourceRef::Mono(m) => {
                    self.validate(m.backing.life())?;
                    m.resident(renderer)
                }
                ResourceRef::Buffer(b) => {
                    self.validate(b.life())?;
                    !b.is_locked() && renderer.buffer_resident(&b.snapshot()?)
                }
                ResourceRef::Surface(s) => {
                    self.validate(s.life())?;
                    renderer.image_resident(s.image())
                }
                ResourceRef::Texture(t) => {
                    self.validate(t.life())?;
                    t.levels
                        .iter()
                        .flatten()
                        .all(|s| renderer.image_resident(s.image()))
                }
            };
            if !accessible {
                result = Residency::SharedMemory;
            }
        }
        Ok(result)
    }
}

#[derive(Clone, Copy)]
pub struct VolumeBox {
    pub left: u32,
    pub top: u32,
    pub right: u32,
    pub bottom: u32,
    pub front: u32,
    pub back: u32,
}
pub struct VolumeLock {
    slices: Vec<resources::SurfaceLock>,
    bytes: Vec<u8>,
    row_pitch: u32,
    slice_pitch: usize,
    readonly: bool,
}
impl Texture {
    pub fn lock_box(
        &self,
        level: usize,
        bounds: Option<VolumeBox>,
        flags: LockFlags,
    ) -> Result<VolumeLock> {
        if self.kind != TextureKind::Volume {
            return Err(Error::INVALID_CALL);
        }
        let level = self.levels.get(level).ok_or(Error::INVALID_CALL)?;
        let img = level[0].image();
        let b = bounds.unwrap_or(VolumeBox {
            left: 0,
            top: 0,
            right: img.width(),
            bottom: img.height(),
            front: 0,
            back: level.len() as u32,
        });
        let range = level
            .get(b.front as usize..b.back as usize)
            .filter(|v| !v.is_empty())
            .ok_or(Error::INVALID_CALL)?;
        let rect = Rect {
            left: b.left,
            top: b.top,
            right: b.right,
            bottom: b.bottom,
        };
        if b.left >= b.right
            || b.top >= b.bottom
            || b.right > img.width()
            || b.bottom > img.height()
        {
            return Err(Error::INVALID_CALL);
        }
        let row_pitch = img.pitch();
        let slice_pitch = (row_pitch as usize)
            .checked_mul(img.height() as usize)
            .ok_or(Error::OUT_OF_MEMORY)?;
        let mut slices = Vec::new();
        slices
            .try_reserve_exact(range.len())
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        for slice in range {
            slices.push(slice.lock(Some(rect), flags)?);
        }
        let len = (slices.len() - 1)
            .checked_mul(slice_pitch)
            .and_then(|v| v.checked_add(slices.last()?.bytes().len()))
            .ok_or(Error::OUT_OF_MEMORY)?;
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(len)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        bytes.resize(len, 0);
        for (src, dst) in slices.iter().zip(bytes.chunks_mut(slice_pitch)) {
            dst[..src.bytes().len()].copy_from_slice(src.bytes());
        }
        Ok(VolumeLock {
            slices,
            bytes,
            row_pitch,
            slice_pitch,
            readonly: flags.0 & LockFlags::READ_ONLY != 0,
        })
    }
}
impl VolumeLock {
    pub fn row_pitch(&self) -> u32 {
        self.row_pitch
    }
    pub fn slice_pitch(&self) -> usize {
        self.slice_pitch
    }
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
    pub fn bytes_mut(&mut self) -> Result<&mut [u8]> {
        if self.readonly {
            return Err(Error::INVALID_CALL);
        }
        Ok(&mut self.bytes)
    }
    pub fn unlock(self) -> Result<()> {
        for (mut lock, src) in self
            .slices
            .into_iter()
            .zip(self.bytes.chunks(self.slice_pitch))
        {
            if !self.readonly {
                let dst = lock.bytes_mut()?;
                dst.copy_from_slice(&src[..dst.len()]);
            }
            lock.unlock()?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn system_texture_leases_share_host_memory_and_volume_boxes_keep_slice_pitch() {
        let mut d = Factory::new(Version::D3d9Ex)
            .create_device(
                1,
                7,
                PresentationParameters::windowed(2, 2, PixelFormat::Argb8888),
            )
            .unwrap();
        let desc = TextureCreate {
            width: 3,
            height: 2,
            levels: 1,
            format: PixelFormat::Bgr24,
            usage: Usage(0),
            pool: Pool::SystemMemory,
        };
        let host = Image::with_pitch(3, 2, PixelFormat::Bgr24, 9).unwrap();
        let mut pointer = 0x2000;
        let tex = d
            .create_texture_with_handle(
                desc,
                Some(&mut pointer),
                PointerWidth::Bits32,
                &mut SharedResources::new(),
                |span| {
                    assert_eq!((span.address, span.byte_len, span.pitch), (0x2000, 18, 9));
                    Ok(host.clone())
                },
            )
            .unwrap();
        host.try_write(|data| data[12] = 0xde).unwrap();
        let lock = tex
            .surface(0, 0)
            .unwrap()
            .lock(None, LockFlags(LockFlags::READ_ONLY))
            .unwrap();
        assert_eq!(lock.bytes()[12], 0xde);
        lock.unlock().unwrap();
        let volume = d
            .create_texture(
                TextureKind::Volume,
                4,
                4,
                3,
                1,
                PixelFormat::Argb8888,
                Usage(0),
                Pool::SystemMemory,
            )
            .unwrap();
        let mut sub = volume
            .lock_box(
                0,
                Some(VolumeBox {
                    left: 1,
                    top: 1,
                    right: 3,
                    bottom: 2,
                    front: 1,
                    back: 3,
                }),
                LockFlags(0),
            )
            .unwrap();
        assert_eq!((sub.row_pitch(), sub.slice_pitch()), (16, 64));
        sub.bytes_mut().unwrap()[64..72].fill(0x30);
        sub.unlock().unwrap();
        let read = volume
            .lock_box(0, None, LockFlags(LockFlags::READ_ONLY))
            .unwrap();
        assert_eq!(&read.bytes()[148..156], &[0x30; 8]);
    }
}
