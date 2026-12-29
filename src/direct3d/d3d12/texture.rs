mod view;
pub(crate) use view::SampleRange;
mod array;
mod placement;
pub(super) use array::WeakTexture;
pub use placement::TextureHeap;
pub(crate) mod layout;
use super::{
    Device, Error, ResourceState, Result,
    state::{Class, Tracking},
};
use crate::{
    dxgi,
    graphics::{
        Image, PixelFormat, Renderer,
        modern::{SamplePattern, Sampling, TextureAspect},
    },
};
use std::rc::Rc;

#[derive(Clone, Copy)]
enum Allocation<'a> {
    Committed(u32),
    Imported(&'a [Image]),
    Placed(&'a placement::Placement<'a>),
    Reserved(&'a crate::graphics::tiled::TileMemory, u32, u32),
}

// Identically placed depth views must agree on the last sample pattern
// even when each alias has an independent resource state.
pub(super) type DepthPositions = Rc<super::state::DepthCell>;

pub(super) struct Color {
    // Different 11On12 devices can project the same native allocation.
    pub(super) keyed: std::cell::RefCell<std::rc::Weak<dxgi::KeyedState>>,
    pub depth_positions: Option<DepthPositions>,
    pub device: super::device::Owner,
    pub image: Image,
    pub sample_pattern: SamplePattern,
    pub tracking: Tracking,
    pub stencil: Option<Box<Tracking>>,
    pub(super) committed_heap_flags: u32,
    pub planes: Option<Rc<placement::Planes>>,
}

impl Color {
    pub(super) fn tracking_for(&self, aspect: TextureAspect) -> &Tracking {
        match aspect {
            TextureAspect::Stencil => self.stencil.as_deref().expect("validated stencil aspect"),
            _ => &self.tracking,
        }
    }

    pub(super) fn trackers(&self) -> impl Iterator<Item = &Tracking> {
        std::iter::once(&self.tracking).chain(self.stencil.as_deref())
    }
}

/// Only the public resource retains DXGI's resize lease. Recorded commands keep
/// the actual fixed-index image, even across a subsequent resize.
#[derive(Clone)]
pub struct Texture {
    pub(super) storage: Option<Rc<array::Storage>>,
    pub(super) color: Rc<Color>,
    pub(super) lease: Option<dxgi::BackBuffer>,
}

impl Device {
    pub fn texture_from_back_buffer(&self, buffer: dxgi::BackBuffer) -> Result<Texture> {
        self.check_live()?;
        if !buffer.device().same_device(self.dxgi_device()) || !buffer.render_target() {
            return Err(Error::INVALID_ARGUMENT);
        }
        let state = buffer.d3d12_state().ok_or(Error::INVALID_ARGUMENT)?;
        Ok(Texture {
            storage: None,
            color: Rc::new(Color {
                keyed: Default::default(),
                depth_positions: None,
                stencil: None,
                sample_pattern: Default::default(),
                device: self.owner(),
                image: buffer.image().clone(),
                planes: None,
                committed_heap_flags: 0,
                tracking: Tracking::back_buffer(state, buffer.shader_input()),
            }),
            lease: Some(buffer),
        })
    }

    pub fn create_render_target(
        &self,
        width: u32,
        height: u32,
        format: PixelFormat,
        initial: ResourceState,
    ) -> Result<Texture> {
        self.create_texture_2d([width, height], format, 1, 1, initial)
    }

    /// Single-mip committed Texture2D. The physical image owns the entire
    /// sample allocation even after its last public D3D12 view is released.
    pub fn create_texture_2d(
        &self,
        size: [u32; 2],
        format: PixelFormat,
        samples: u32,
        flags: u32,
        initial: ResourceState,
    ) -> Result<Texture> {
        self.create_plane(
            size,
            format,
            Sampling {
                count: samples,
                pattern: SamplePattern::Default,
            },
            flags,
            initial,
            Allocation::Committed(0),
        )
    }

    fn create_plane(
        &self,
        [width, height]: [u32; 2],
        format: PixelFormat,
        sampling: Sampling,
        flags: u32,
        initial: ResourceState,
        allocation: Allocation,
    ) -> Result<Texture> {
        self.check_live()?;
        let samples = sampling.count;
        if width == 0
            || height == 0
            || width.max(height) > self.texture_limit()
            || samples == 0
            || !samples.is_power_of_two()
            || flags & 3 == 3
            || flags & 32 != 0 && (samples != 1 || flags & 2 != 0)
            || flags & 2 != 0 && flags & 4 != 0
            || format.is_depth() != (flags & 2 != 0)
            || samples != 1 && (flags & 3 == 0 || flags & 4 != 0)
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let support = self.texture_support(format);
        let base_color = matches!(format, PixelFormat::Abgr8888 | PixelFormat::Argb8888);
        if flags & !(15 | 32) != 0
            || format.block_bytes() == 0
            || matches!(format, PixelFormat::Video(_))
            || format.block_extent() > 1 && (samples != 1 || flags & 7 != 0)
            || !base_color && !support.texture_2d
            || flags & 1 != 0 && !base_color && !support.render_target
            || flags & 2 != 0 && !support.depth_stencil
            || flags & 4 != 0 && !support.typed_uav_store
            || !support.supports_attachment_count(samples)
        {
            return Err(Error::UNSUPPORTED);
        }
        let mut tracking = Tracking::new(Class::Texture { flags }, initial)?;
        let row = format.row_bytes(width).ok_or(Error::OUT_OF_MEMORY)?;
        let bytes = u64::from(row) * u64::from(format.rows(height)) * u64::from(samples);

        let allocate = || -> Result<Image> {
            Ok(
                Image::gpu_surface_with_samples(width, height, format, samples)
                    .map_err(dxgi::Error::from)?,
            )
        };
        let depth = || format.is_depth().then(DepthPositions::default);
        let (image, depth_positions, planes) = match allocation {
            Allocation::Placed(p) => {
                tracking.charge = Some(p.charge.clone());
                tracking.placement = Some(p.range.clone());
                let (image, positions) = p.image(|| Ok((allocate()?, depth())))?;
                (image, positions, Some(p.planes.clone()))
            }
            Allocation::Imported(images) => {
                let [image] = images else {
                    return Err(Error::INVALID_ARGUMENT);
                };
                if image.width() != width
                    || image.height() != height
                    || image.format() != format
                    || image.sample_count() != samples
                    || image.tiled_resource().is_some()
                {
                    return Err(Error::INVALID_ARGUMENT);
                }
                // The source allocation owns the charge, also through this image.
                (image.clone(), depth(), None)
            }
            Allocation::Committed(flags) => {
                let image = allocate()?;
                let charge = self.heap_charge(bytes, flags)?;
                image.set_shared_charge(&charge);
                tracking.charge = Some(charge);
                (image, depth(), None)
            }
            Allocation::Reserved(memory, subresource, z) => {
                tracking.tiles = Some(memory.clone());
                let mut image = allocate()?;
                image
                    .attach_tiles(crate::graphics::tiled::TileImage {
                        memory: memory.clone(),
                        subresource,
                        z,
                    })
                    .map_err(dxgi::Error::from)?;
                (image, depth(), None)
            }
        };
        Ok(Texture {
            storage: None,
            color: Rc::new(Color {
                keyed: Default::default(),
                depth_positions,
                sample_pattern: sampling.pattern,
                device: self.owner(),
                image,
                stencil: format
                    .has_stencil()
                    .then(|| Box::new(tracking.sibling_plane())),
                tracking,
                planes,
                committed_heap_flags: match allocation {
                    Allocation::Committed(flags) => flags,
                    _ => 0,
                },
            }),
            lease: None,
        })
    }
}

impl Texture {
    pub(crate) fn native_owner(&self) -> (usize, std::rc::Weak<dyn std::any::Any>) {
        match &self.lease {
            Some(buffer) => buffer.native_owner(),
            None => (0, Rc::<Color>::downgrade(&self.color)),
        }
    }

    pub(crate) fn dxgi_device(&self) -> &dxgi::Device {
        &self.color.device
    }

    pub(crate) fn heap_flags(&self) -> u32 {
        self.color
            .planes
            .as_ref()
            .map_or(self.color.committed_heap_flags, |p| p.heap_flags)
    }

    pub fn flags(&self) -> u32 {
        self.color.tracking.resource_flags()
    }

    pub(crate) fn sample_pattern(&self) -> SamplePattern {
        self.color.sample_pattern
    }

    pub fn sample_count(&self) -> u32 {
        self.color.image.sample_count()
    }

    pub(crate) fn dxgi_format(&self) -> u32 {
        self.layout().format
    }
    pub(crate) fn attachment_format(&self) -> u32 {
        crate::graphics::modern::dxgi_format(self.format()).unwrap_or_default()
    }

    pub fn format(&self) -> PixelFormat {
        self.color.image.format()
    }

    pub fn state(&self) -> ResourceState {
        self.color.tracking.state()
    }

    pub fn same_object(&self, other: &Self) -> bool {
        match (&self.lease, &other.lease) {
            (Some(first), Some(second)) => first.same_object(second),
            _ => Rc::ptr_eq(&self.color, &other.color),
        }
    }

    pub fn extent(&self) -> [u32; 2] {
        [self.color.image.width(), self.color.image.height()]
    }

    pub async fn read_pixels(&self, renderer: &mut impl Renderer) -> Result<Vec<u8>> {
        self.color.device.check_renderer(renderer)?;
        let image = &self.color.image;
        renderer.synchronize_image(image).await?;
        self.color.device.check_live()?;
        image
            .try_read(<[u8]>::to_vec)
            .map_err(|e| dxgi::Error::from(e).into())
    }
}
