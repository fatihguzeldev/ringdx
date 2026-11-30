use super::*;
use crate::direct3d::programmed::Response;
use crate::shaders::TextureDimension;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Shape {
    Flat,
    Cube,
    Volume(u32),
}

impl Shape {
    pub(super) fn volume_depth(self) -> u32 {
        match self {
            Self::Volume(depth) => depth,
            _ => 1,
        }
    }

    pub(super) fn dimension(self) -> TextureDimension {
        match self {
            Self::Flat => TextureDimension::D2,
            Self::Cube => TextureDimension::Cube,
            Self::Volume(_) => TextureDimension::D3,
        }
    }

    pub(super) fn planes(self, level: u32) -> u32 {
        match self {
            Self::Flat => 1,
            Self::Cube => 6,
            Self::Volume(depth) => (depth >> level).max(1),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Box3d {
    pub left: u32,
    pub top: u32,
    pub front: u32,
    pub right: u32,
    pub bottom: u32,
    pub back: u32,
}

impl Box3d {
    fn rect(self) -> Rect {
        Rect::new(
            self.left as i32,
            self.top as i32,
            self.right as i32,
            self.bottom as i32,
        )
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct VolumeDesc {
    #[serde(flatten)]
    pub image: TextureDesc,
    pub depth: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BoxLease {
    pub token: u64,
    pub region: Box3d,
    pub row_pitch: u32,
    pub slice_pitch: u32,
    #[serde(with = "serde_bytes")]
    pub bytes: Vec<u8>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum TextureRequest {
    GetContainer {
        view: Handle,
    },
    CreateCube {
        spec: ImageSpec,
    },
    CreateVolume {
        spec: ImageSpec,
        depth: u32,
    },
    CubeSurface {
        texture: Handle,
        face: u32,
        level: u32,
    },
    VolumeLevel {
        texture: Handle,
        level: u32,
    },
    AddDirtyRect {
        texture: Handle,
        face: Option<u32>,
        rect: Option<Rect>,
    },
    AddDirtyBox {
        texture: Handle,
        region: Option<Box3d>,
    },
    LevelCount {
        texture: Handle,
    },
    DescribeVolume {
        texture: Handle,
        #[serde(default)]
        level: u32,
    },
    LockBox {
        texture: Handle,
        #[serde(default)]
        level: u32,
        region: Option<Box3d>,
        #[serde(default)]
        flags: LockFlags,
    },
    UnlockBox {
        texture: Handle,
        #[serde(default)]
        level: u32,
        token: u64,
        #[serde(default, with = "serde_bytes")]
        bytes: Vec<u8>,
    },
}

#[derive(Clone, Copy)]
pub(super) struct LockedVolume {
    pub(super) holder: Handle,
    token: u64,
    region: Box3d,
    flags: LockFlags,
}

impl ImageResource {
    pub(in crate::direct3d::programmed) fn dimension(&self) -> TextureDimension {
        self.shape.dimension()
    }

    pub(in crate::direct3d::programmed) fn sampled_planes(
        &self,
        graphics: &mut Graphics,
        mipmaps: bool,
        palette: Option<&crate::graphics::Palette>,
    ) -> Result<(Texture, Vec<Texture>, u32)> {
        let base_count = self.shape.planes(0) as usize;
        let count = if mipmaps {
            self.levels.len()
        } else {
            base_count
        };
        let mut images = self.levels[..count]
            .iter()
            .map(|plane| plane.borrow_mut().sampled(graphics, palette));
        let base = images.next().ok_or(Error::INVALID_CALL)??;
        Ok((base, images.collect::<Result<Vec<_>>>()?, base_count as u32))
    }

    pub(in crate::direct3d::programmed) fn level_planes(
        &self,
        level: u32,
    ) -> Result<&[Rc<RefCell<ImageLevel>>]> {
        if level >= u32::BITS {
            return Err(Error::INVALID_CALL);
        }
        let start = (0..level)
            .map(|index| self.shape.planes(index) as usize)
            .sum::<usize>();
        self.levels
            .get(start..start + self.shape.planes(level) as usize)
            .ok_or(Error::INVALID_CALL)
    }

    pub(in crate::direct3d::programmed) fn level_count(&self) -> u32 {
        let mut planes = self.levels.len();
        let mut count = 0;
        while planes > 0 {
            planes -= self.shape.planes(count) as usize;
            count += 1;
        }
        count
    }

    fn volume_planes(&self, level: u32) -> Result<&[Rc<RefCell<ImageLevel>>]> {
        if !matches!(self.shape, Shape::Volume(_)) {
            return Err(Error::INVALID_CALL);
        }
        self.level_planes(level)
    }
}

impl Session {
    pub(in crate::direct3d::programmed) fn texture_request(
        &mut self,
        graphics: &mut Graphics,
        owner: Handle,
        request: TextureRequest,
    ) -> Result<Response> {
        use TextureRequest::*;
        let gpu_available = self.resource_gpu_available(owner)?;
        if !gpu_available {
            let texture = match &request {
                LockBox { texture, .. } | UnlockBox { texture, .. } => Some(*texture),
                _ => None,
            };
            if let Some(texture) = texture {
                for plane in &self.image(texture, owner)?.levels {
                    plane.borrow_mut().detach_after_loss(graphics);
                }
            }
        }
        match request {
            GetContainer { view } => {
                let resource = self.resource(view, owner)?;
                let image = self.image(view, owner)?;
                if !image.surface {
                    return Err(Error::INVALID_CALL);
                }
                if let Some(parent) = resource.container {
                    self.add_ref(parent)?;
                    return Ok(Response::Handle(parent));
                }
                if self.device(owner)?.chain.back_buffers.contains(&view) {
                    return Ok(Response::Handle(self.implicit_chain_handle(owner)?));
                }
                self.add_ref(owner)?;
                Ok(Response::Handle(owner))
            }
            CreateCube { spec } => {
                if spec.desc.width != spec.desc.height {
                    return Err(Error::INVALID_CALL);
                }
                self.create_shaped_image(graphics, owner, spec, Shape::Cube)
            }
            CreateVolume { spec, depth } => {
                // 2,048 is the WebGPU core three-dimensional extent guaranteed to this device.
                if depth == 0
                    || depth.max(spec.desc.width).max(spec.desc.height) > 2048
                    || depth > graphics.max_extent()
                    || spec.usage.has(Usage::RENDER_TARGET)
                {
                    return Err(Error::INVALID_CALL);
                }
                self.create_shaped_image(graphics, owner, spec, Shape::Volume(depth))
            }
            CubeSurface {
                texture,
                face,
                level,
            } => {
                let image = self.image(texture, owner)?;
                if image.shape != Shape::Cube {
                    return Err(Error::INVALID_CALL);
                }
                let plane = image
                    .level_planes(level)?
                    .get(face as usize)
                    .ok_or(Error::INVALID_CALL)?
                    .clone();
                Ok(Response::Handle(self.subresource_view(
                    owner,
                    texture,
                    vec![plane],
                    Shape::Flat,
                )?))
            }
            VolumeLevel { texture, level } => {
                let image = self.image(texture, owner)?;
                if image.surface {
                    return Err(Error::INVALID_CALL);
                }
                let planes = image.volume_planes(level)?.to_vec();
                let depth = planes.len() as u32;
                Ok(Response::Handle(self.subresource_view(
                    owner,
                    texture,
                    planes,
                    Shape::Volume(depth),
                )?))
            }
            AddDirtyRect {
                texture,
                face,
                rect,
            } => {
                let image = self.image(texture, owner)?;
                if image.surface
                    || !matches!(
                        (image.shape, face),
                        (Shape::Flat, None) | (Shape::Cube, Some(0..=5))
                    )
                {
                    return Err(Error::INVALID_CALL);
                }
                let mut plane = image.level_planes(0)?[face.unwrap_or(0) as usize].borrow_mut();
                let rect = rect.unwrap_or(plane.desc.rect());
                if !plane.desc.rect().contains(rect) {
                    return Err(Error::INVALID_CALL);
                }
                plane.mark_dirty(rect);
                Ok(Response::Unit)
            }
            AddDirtyBox { texture, region } => {
                let image = self.image(texture, owner)?;
                if image.surface {
                    return Err(Error::INVALID_CALL);
                }
                let planes = image.volume_planes(0)?;
                let desc = planes[0].borrow().desc;
                let region = region.unwrap_or(Box3d {
                    left: 0,
                    top: 0,
                    front: 0,
                    right: desc.width,
                    bottom: desc.height,
                    back: planes.len() as u32,
                });
                if !desc.rect().contains(region.rect())
                    || region.front >= region.back
                    || region.back as usize > planes.len()
                {
                    return Err(Error::INVALID_CALL);
                }
                for plane in &planes[region.front as usize..region.back as usize] {
                    plane.borrow_mut().mark_dirty(region.rect());
                }
                Ok(Response::Unit)
            }
            LevelCount { texture } => {
                let image = self.image(texture, owner)?;
                if image.surface {
                    return Err(Error::INVALID_CALL);
                }
                Ok(Response::Number(image.level_count()))
            }
            DescribeVolume { texture, level } => {
                let planes = self.image(texture, owner)?.volume_planes(level)?;
                Ok(Response::Volume(VolumeDesc {
                    image: planes[0].borrow().desc,
                    depth: planes.len() as u32,
                }))
            }
            LockBox {
                texture,
                level,
                region,
                flags,
            } => Ok(Response::BoxLease(
                self.lock_box(graphics, owner, texture, level, region, flags)?,
            )),
            UnlockBox {
                texture,
                level,
                token,
                bytes,
            } => {
                self.unlock_box(graphics, owner, texture, level, token, bytes)?;
                Ok(Response::Unit)
            }
        }
    }

    fn create_shaped_image(
        &mut self,
        graphics: &mut Graphics,
        owner: Handle,
        spec: ImageSpec,
        shape: Shape,
    ) -> Result<Response> {
        if spec.surface
            || spec.desc.format.is_depth()
            || self.device(owner)?.version.is_ex() && spec.pool == Pool::Managed
        {
            return Err(Error::INVALID_CALL);
        }
        let image = allocate_image(graphics, spec, shape, self.resource_gpu_available(owner)?)?;
        Ok(Response::Handle(self.add_resource(
            owner,
            spec.pool,
            spec.usage,
            ResourceKind::Image(image),
            false,
        )?))
    }

    fn lock_box(
        &mut self,
        graphics: &mut Graphics,
        owner: Handle,
        texture: Handle,
        level: u32,
        region: Option<Box3d>,
        flags: LockFlags,
    ) -> Result<BoxLease> {
        let resource = self.resource(texture, owner)?;
        flags.validate(LockKind::Image, resource.pool, resource.usage)?;
        let image = self.image(texture, owner)?;
        if !image.lockable {
            return Err(Error::INVALID_CALL);
        }
        let planes = image.volume_planes(level)?;
        let desc = planes[0].borrow().desc;
        let full = Box3d {
            left: 0,
            top: 0,
            front: 0,
            right: desc.width,
            bottom: desc.height,
            back: planes.len() as u32,
        };
        let region = region.unwrap_or(full);
        if planes[0].borrow().locked()
            || !desc.rect().contains(region.rect())
            || region.front >= region.back
            || region.back > full.back
            || flags.has(LockFlags::DISCARD) && region != full
        {
            return Err(Error::INVALID_CALL);
        }
        let slice_desc = TextureDesc {
            width: region.rect().width(),
            height: region.rect().height(),
            ..desc
        };
        let row_pitch = slice_desc.pitch()?;
        let slice_pitch = row_pitch
            .checked_mul(slice_desc.height)
            .ok_or(Error::OUT_OF_VIDEO_MEMORY)?;
        let len = slice_pitch
            .checked_mul(region.back - region.front)
            .ok_or(Error::OUT_OF_VIDEO_MEMORY)?;
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(len as usize)
            .map_err(|_| Error::OUT_OF_VIDEO_MEMORY)?;
        for plane in &planes[region.front as usize..region.back as usize] {
            let plane = plane.borrow();
            let mut slice = PixelData::zeroed(slice_desc)?;
            if !flags.has(LockFlags::DISCARD) {
                if let Some(gpu) = &plane.gpu {
                    if flags.has(LockFlags::DO_NOT_WAIT) && graphics.texture_busy(gpu) {
                        return Err(Error::WAS_STILL_DRAWING);
                    }
                    let pixels = graphics.pixels(gpu).ok_or_else(|| Error::Readback {
                        texture: gpu.clone(),
                    })?;
                    copy_rows(pixels, &mut slice, desc, region.rect(), (0, 0));
                } else if let Some(cpu) = &plane.cpu {
                    copy_rows(cpu, &mut slice, desc, region.rect(), (0, 0));
                }
            }
            bytes.extend_from_slice(&slice.bytes);
        }
        let first = planes[0].clone();
        let token = self.next_lease()?;
        first.borrow_mut().volume_lock = Some(LockedVolume {
            holder: texture,
            token,
            region,
            flags,
        });
        Ok(BoxLease {
            token,
            region,
            row_pitch,
            slice_pitch,
            bytes,
        })
    }

    fn unlock_box(
        &self,
        graphics: &mut Graphics,
        owner: Handle,
        texture: Handle,
        level: u32,
        token: u64,
        bytes: Vec<u8>,
    ) -> Result<()> {
        let planes = self.image(texture, owner)?.volume_planes(level)?;
        let lease = planes[0].borrow().volume_lock.ok_or(Error::INVALID_CALL)?;
        if lease.token != token || lease.holder != texture {
            return Err(Error::INVALID_CALL);
        }
        let region = lease.region;
        if lease.flags.has(LockFlags::READ_ONLY) {
            if !bytes.is_empty() {
                return Err(Error::INVALID_CALL);
            }
        } else {
            let desc = planes[0].borrow().desc;
            let rect = region.rect();
            let slice = TextureDesc {
                width: rect.width(),
                height: rect.height(),
                ..desc
            };
            let size = slice.byte_len()?;
            if size.checked_mul((region.back - region.front) as usize) != Some(bytes.len()) {
                return Err(Error::INVALID_CALL);
            }
            let pitch = slice.pitch()?;
            let affected = &planes[region.front as usize..region.back as usize];
            let mut writes = Vec::with_capacity(affected.len());
            for (plane, bytes) in affected.iter().zip(bytes.chunks_exact(size)) {
                let mut plane = plane.borrow_mut();
                let gpu =
                    if self.resource_gpu_available(owner)? && lease.flags.has(LockFlags::DISCARD) {
                        Some(graphics.create_texture(desc)?)
                    } else {
                        plane.gpu.clone()
                    };
                if gpu.is_none() {
                    plane.cpu_storage()?;
                }
                writes.push((
                    gpu,
                    PixelData {
                        bytes: bytes.to_vec(),
                        pitch,
                    },
                ));
            }
            for (plane, (gpu, pixels)) in affected.iter().zip(writes) {
                let mut plane = plane.borrow_mut();
                if let Some(gpu) = gpu {
                    graphics.upload(&gpu, rect, pixels)?;
                    plane.gpu = Some(gpu);
                } else {
                    copy_rows(
                        &pixels,
                        plane.cpu_storage()?,
                        slice,
                        slice.rect(),
                        (region.left, region.top),
                    );
                }
                if !lease.flags.has(LockFlags::NO_DIRTY_UPDATE) {
                    plane.mark_dirty(rect);
                }
            }
        }
        planes[0].borrow_mut().volume_lock = None;
        Ok(())
    }
}
