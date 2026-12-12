//! One state per D3D12 subresource. A volume mip has several image planes,
//! all sharing the same state, while array layers transition independently.
use super::{Color, Device, Error, ResourceState, Result, Texture, layout::Layout};
use crate::graphics::modern::pixel_format;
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
    pub(crate) fn create_texture_layout(
        &self,
        layout: Layout,
        samples: u32,
        flags: u32,
        initial: ResourceState,
    ) -> Result<Texture> {
        self.allocate_texture(layout, samples, flags, initial, None)
    }

    pub(super) fn allocate_texture(
        &self,
        layout: Layout,
        samples: u32,
        flags: u32,
        initial: ResourceState,
        placement: Option<&super::placement::Placement>,
    ) -> Result<Texture> {
        let shape = layout.normalized().ok_or(Error::INVALID_ARGUMENT)?;
        let storage_format = if flags & 2 != 0 {
            shape.depth_format()
        } else {
            shape.format
        };
        let format = pixel_format(storage_format).ok_or(Error::UNSUPPORTED)?;
        if shape.dimension == 1
            || samples > 1 && (shape.dimension != 3 || shape.mips != 1)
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
                samples,
                flags,
                initial,
                placement,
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
                let mut plane = self
                    .create_plane([width, height], format, samples, flags, initial, placement)?
                    .color;
                if shape.dimension == 4 && z != 0 {
                    Rc::get_mut(&mut plane).unwrap().tracking =
                        planes.last().unwrap().tracking.clone();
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
