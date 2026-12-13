//! One state per D3D12 subresource. A volume mip has several image planes,
//! all sharing the same state, while array layers transition independently.
use super::{Allocation, Color, Device, Error, ResourceState, Result, Texture, layout::Layout};
use crate::graphics::modern::{ColorFamily, Sampling, dxgi_format, pixel_format};
use std::rc::{Rc, Weak};

pub(in crate::direct3d::d3d12) struct Storage {
    layout: Layout,
    // Mip-major to bind directly to the modern texture view.
    planes: Vec<Rc<Color>>,
}

pub(in crate::direct3d::d3d12) struct WeakTexture {
    color: Weak<Color>,
    storage: Option<Weak<Storage>>,
}

impl WeakTexture {
    pub(in crate::direct3d::d3d12) fn upgrade(&self) -> Result<Texture> {
        Ok(Texture {
            color: self.color.upgrade().ok_or(Error::INVALID_ARGUMENT)?,
            storage: self
                .storage
                .as_ref()
                .map(|s| s.upgrade().ok_or(Error::INVALID_ARGUMENT))
                .transpose()?,
            lease: None,
        })
    }
}

impl Layout {
    pub(crate) fn depth(self, mip: u32) -> u32 {
        if self.dimension == 4 {
            (self.layers >> mip).max(1)
        } else {
            self.layers
        }
    }
    fn offset(self, mip: u32) -> usize {
        if self.dimension == 4 {
            (0..mip).map(|m| self.depth(m) as usize).sum()
        } else {
            (mip * self.layers) as usize
        }
    }
}

impl Device {
    #[cfg(test)]
    pub(crate) fn create_texture_layout(
        &self,
        layout: Layout,
        samples: u32,
        flags: u32,
        initial: ResourceState,
    ) -> Result<Texture> {
        self.committed_texture_with_flags(
            layout,
            Sampling {
                count: samples,
                ..Sampling::SINGLE
            },
            flags,
            initial,
            0,
        )
    }

    pub(crate) fn import_interop_images(
        &self,
        layout: Layout,
        sampling: Sampling,
        flags: u32,
        images: &[crate::graphics::Image],
    ) -> Result<Texture> {
        self.allocate_texture(
            layout,
            sampling,
            flags,
            ResourceState::COMMON,
            Allocation::Imported(images),
        )
    }

    pub(crate) fn committed_texture_with_flags(
        &self,
        layout: Layout,
        sampling: Sampling,
        flags: u32,
        initial: ResourceState,
        heap_flags: u32,
    ) -> Result<Texture> {
        self.allocate_texture(
            layout,
            sampling,
            flags,
            initial,
            Allocation::Committed(heap_flags),
        )
    }

    pub fn create_reserved_texture_2d(
        &self,
        [width, height]: [u32; 2],
        format: crate::graphics::PixelFormat,
        flags: u32,
        initial: ResourceState,
    ) -> Result<Texture> {
        self.create_reserved_texture(
            Layout {
                dimension: 3,
                width,
                height,
                layers: 1,
                mips: 1,
                format: crate::graphics::modern::dxgi_format(format).ok_or(Error::UNSUPPORTED)?,
            },
            Sampling::SINGLE,
            flags,
            initial,
        )
    }

    pub fn create_reserved_texture_3d(
        &self,
        [width, height, depth]: [u32; 3],
        mips: u32,
        format: crate::graphics::PixelFormat,
        flags: u32,
        initial: ResourceState,
    ) -> Result<Texture> {
        self.create_reserved_texture(
            Layout {
                dimension: 4,
                width,
                height,
                layers: depth,
                mips,
                format: crate::graphics::modern::dxgi_format(format).ok_or(Error::UNSUPPORTED)?,
            },
            Sampling::SINGLE,
            flags,
            initial,
        )
    }

    pub(crate) fn create_reserved_texture(
        &self,
        layout: Layout,
        sampling: Sampling,
        flags: u32,
        initial: ResourceState,
    ) -> Result<Texture> {
        use crate::graphics::{
            modern::TextureDimension,
            tiled::{TileClass, TileLayout, TileMemory},
        };
        let shape = layout.normalized().ok_or(Error::INVALID_ARGUMENT)?;
        let storage = if flags & 2 != 0 {
            shape.depth_format()
        } else {
            shape.format
        };
        let format = pixel_format(storage).ok_or(Error::UNSUPPORTED)?;
        let (dimension, layers) = match shape.dimension {
            3 if shape.layers > 1 => (TextureDimension::D2Array, shape.layers),
            3 => (TextureDimension::D2, 1),
            4 => (TextureDimension::D3, 1),
            _ => return Err(Error::INVALID_ARGUMENT),
        };
        let layout = TileLayout::texture(
            shape.extent(0),
            shape.mips,
            layers,
            dimension,
            format,
            sampling.count,
        )
        .ok_or(Error::UNSUPPORTED)?;
        let class = if flags & 3 == 0 {
            TileClass::Texture
        } else {
            TileClass::Attachment
        };
        let memory = TileMemory::reserved(layout, class);
        self.allocate_texture(
            shape,
            sampling,
            flags,
            initial,
            Allocation::Reserved(&memory, 0, 0),
        )
    }

    pub(super) fn allocate_texture(
        &self,
        layout: Layout,
        sampling: Sampling,
        flags: u32,
        initial: ResourceState,
        allocation: Allocation,
    ) -> Result<Texture> {
        let shape = layout.normalized().ok_or(Error::INVALID_ARGUMENT)?;
        let storage_format = if flags & 2 != 0 {
            shape.depth_format()
        } else if matches!(allocation, Allocation::Imported(_))
            && let Some(family) = ColorFamily::from_dxgi(shape.format)
        {
            // Preserve the resource's typeless public descriptor while
            // validating every imported image against its canonical member.
            dxgi_format(family.storage_format()).ok_or(Error::UNSUPPORTED)?
        } else {
            shape.format
        };
        let format = pixel_format(storage_format).ok_or(Error::UNSUPPORTED)?;
        if matches!(allocation, Allocation::Imported(images) if images.len() != shape.offset(shape.mips))
            || shape.dimension == 1
            || sampling.count > 1 && (shape.dimension != 3 || shape.mips != 1)
            || shape.dimension == 4 && format.is_depth()
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let caps = self.texture_support(format);
        let limits = self.limits();
        if shape.dimension == 3 && shape.count() == 1 && shape.format == storage_format {
            return self.create_plane(
                [shape.width, shape.height],
                format,
                sampling,
                flags,
                initial,
                allocation,
            );
        }
        if shape.dimension == 2 && !caps.texture_1d
            || shape.dimension == 4
                && (!caps.texture_3d
                    || shape.width.max(shape.height).max(shape.layers) > limits.texture_3d)
            || shape.dimension != 4 && shape.layers > limits.texture_array_layers
            || shape.mips > 1 && !caps.mip
        {
            return Err(Error::UNSUPPORTED);
        }
        let mut planes = Vec::<Rc<Color>>::new();
        planes
            .try_reserve_exact(shape.offset(shape.mips))
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        for mip in 0..shape.mips {
            let [width, height, _] = shape.extent(mip);
            for z in 0..shape.depth(mip) {
                let allocation = match allocation {
                    Allocation::Imported(images) => {
                        Allocation::Imported(&images[planes.len()..=planes.len()])
                    }
                    Allocation::Reserved(memory, ..) if shape.dimension == 4 => {
                        Allocation::Reserved(memory, mip, z)
                    }
                    Allocation::Reserved(memory, ..) => {
                        Allocation::Reserved(memory, z * shape.mips + mip, 0)
                    }
                    other => other,
                };
                let mut plane = self
                    .create_plane(
                        [width, height],
                        format,
                        sampling,
                        flags,
                        initial,
                        allocation,
                    )?
                    .color;
                if shape.dimension == 4 && z != 0 {
                    Rc::get_mut(&mut plane)
                        .unwrap()
                        .tracking
                        .share_usage(&planes.last().unwrap().tracking);
                }
                planes.push(plane);
            }
        }
        Ok(Texture {
            color: planes[0].clone(),
            lease: None,
            storage: Some(Rc::new(Storage {
                layout: shape,
                planes,
            })),
        })
    }
}

impl Texture {
    pub(in crate::direct3d::d3d12) fn planes(&self) -> &[Rc<Color>] {
        self.storage
            .as_ref()
            .map_or(std::slice::from_ref(&self.color), |s| s.planes.as_slice())
    }

    pub(crate) fn visit_charges(
        &self,
        mut visit: impl FnMut(&Rc<crate::graphics::AllocationCharge>) -> Result<()>,
    ) -> Result<()> {
        if self.color.tracking.placement.is_some() {
            return Err(Error::INVALID_ARGUMENT);
        }
        for plane in self.planes() {
            let charge = plane
                .tracking
                .charge
                .as_ref()
                .ok_or(Error::INVALID_ARGUMENT)?;
            visit(charge)?;
        }
        Ok(())
    }

    pub(in crate::direct3d::d3d12) fn weak(&self) -> WeakTexture {
        WeakTexture {
            color: Rc::downgrade(&self.color),
            storage: self.storage.as_ref().map(Rc::downgrade),
        }
    }
    pub(crate) fn layout(&self) -> Layout {
        self.storage.as_ref().map_or_else(
            || Layout {
                dimension: 3,
                width: self.extent()[0],
                height: self.extent()[1],
                layers: 1,
                mips: 1,
                format: self.attachment_format(),
            },
            |s| s.layout,
        )
    }
    pub fn subresource_count(&self) -> u32 {
        self.layout().count()
    }
    pub fn subresource(&self, index: u32) -> Result<Texture> {
        self.slice(index, 0)
    }
    pub(crate) fn slice(&self, index: u32, z: u32) -> Result<Texture> {
        let Some(storage) = &self.storage else {
            return if index == 0 && z == 0 {
                Ok(self.clone())
            } else {
                Err(Error::INVALID_ARGUMENT)
            };
        };
        let shape = storage.layout;
        if index >= shape.count() || z >= shape.extent(index)[2] {
            return Err(Error::INVALID_ARGUMENT);
        }
        let plane = shape.offset(index % shape.mips) + (index / shape.mips + z) as usize;
        Ok(Self {
            color: storage.planes[plane].clone(),
            lease: None,
            storage: None,
        })
    }
}
