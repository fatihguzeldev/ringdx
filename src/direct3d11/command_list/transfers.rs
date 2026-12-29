use super::{DeferredContext, Work};
use crate::{
    direct3d11::{
        Buffer, DepthStencilView, Error, ImmediateContext, Result, ShaderResourceView, Texture2D,
        Texture3D, TextureBox, VolumeData,
        revision1::{ClearTarget, CopyIntent, DiscardKey},
        revision1_discard::DiscardTarget,
        texture::DeferredVolumeMapping,
    },
    graphics::{PixelFormat, Rect, Renderer, SignedRect},
};
use std::{ops::Range, rc::Rc};

pub(super) enum Transfer {
    CopyBuffer(Buffer, u32, Buffer, Range<u32>, bool),
    CopyTexture(Texture2D, Texture2D),
    CopyVolume(Texture3D, Texture3D),
    CopyVolumeRegion {
        destination: (Texture3D, u32, [u32; 3]),
        source: (Texture3D, u32, Option<TextureBox>),
        allow_overlap: bool,
    },
    CopyTextureRegion {
        destination: (Texture2D, u32, u32, [u32; 2]),
        source: (Texture2D, u32, u32, Option<Rect>),
        allow_overlap: bool,
    },
    Resolve((Texture2D, u32, u32), (Texture2D, u32, u32), PixelFormat),
    GenerateMips(ShaderResourceView),
    ClearDepth(DepthStencilView, Option<f32>, Option<u8>),
    ClearView(ClearTarget, [f32; 4], Option<Box<[SignedRect]>>),
    DiscardHint(DiscardTarget, Option<Box<[SignedRect]>>),
    UpdateBufferRegion(Buffer, u32, Rc<[u8]>),
    UpdateVolume(Texture3D, u32, Option<TextureBox>, Rc<[u8]>, u32, u32),
    DiscardVolume(DeferredVolumeMapping),
}

impl DeferredContext {
    pub(in crate::direct3d11) fn record_volume_discard(
        &mut self,
        mapping: DeferredVolumeMapping,
    ) -> Result<()> {
        let key = DiscardKey::volume(mapping.texture());
        self.record_copy_intent(CopyIntent::Discard, key, |context| {
            context.record_work(Work::Transfer(Transfer::DiscardVolume(mapping)))
        })
    }

    pub fn copy_buffer(&mut self, destination: &Buffer, source: &Buffer) -> Result<()> {
        let size = source.desc().byte_width;
        if size != destination.desc().byte_width {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.copy_buffer_region(destination, 0, source, 0..size)
    }

    pub fn copy_buffer_region(
        &mut self,
        destination: &Buffer,
        offset: u32,
        source: &Buffer,
        bytes: Range<u32>,
    ) -> Result<()> {
        self.copy_buffer_region_impl(destination, offset, source, bytes, false)
    }

    pub(in crate::direct3d11) fn copy_buffer_region_impl(
        &mut self,
        destination: &Buffer,
        offset: u32,
        source: &Buffer,
        bytes: Range<u32>,
        allow_overlap: bool,
    ) -> Result<()> {
        self.context
            .check_buffer_copy_impl(destination, source, allow_overlap)?;
        let length = bytes
            .end
            .checked_sub(bytes.start)
            .ok_or(Error::INVALID_ARGUMENT)?;
        if bytes.end > source.desc().byte_width
            || offset
                .checked_add(length)
                .is_none_or(|end| end > destination.desc().byte_width)
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.record_work(Work::Transfer(Transfer::CopyBuffer(
            destination.clone(),
            offset,
            source.clone(),
            bytes,
            allow_overlap,
        )))
    }

    pub fn copy_texture_2d(&mut self, destination: &Texture2D, source: &Texture2D) -> Result<()> {
        self.texture_pair(destination, source)?;
        self.record_work(Work::Transfer(Transfer::CopyTexture(
            destination.clone(),
            source.clone(),
        )))
    }

    pub fn copy_texture_region_at_layer(
        &mut self,
        destination: (&Texture2D, u32, u32, [u32; 2]),
        source: (&Texture2D, u32, u32, Option<Rect>),
    ) -> Result<()> {
        self.copy_texture_region_at_layer_impl(destination, source, false)
    }

    pub(in crate::direct3d11) fn copy_texture_region_at_layer_impl(
        &mut self,
        destination: (&Texture2D, u32, u32, [u32; 2]),
        source: (&Texture2D, u32, u32, Option<Rect>),
        allow_overlap: bool,
    ) -> Result<()> {
        let (to, dest_mip, dest_layer, origin) = destination;
        let (from, src_mip, src_layer, region) = source;
        self.texture_pair(to, from)?;
        self.record_work(Work::Transfer(Transfer::CopyTextureRegion {
            destination: (to.clone(), dest_mip, dest_layer, origin),
            source: (from.clone(), src_mip, src_layer, region),
            allow_overlap,
        }))
    }

    pub fn copy_texture_3d(&mut self, destination: &Texture3D, source: &Texture3D) -> Result<()> {
        self.context.check_volume_copy(destination, source)?;
        self.record_work(Work::Transfer(Transfer::CopyVolume(
            destination.clone(),
            source.clone(),
        )))
    }

    pub fn copy_texture_region_3d(
        &mut self,
        destination: (&Texture3D, u32, [u32; 3]),
        source: (&Texture3D, u32, Option<TextureBox>),
    ) -> Result<()> {
        self.copy_texture_region_3d_impl(destination, source, false)
    }

    pub(in crate::direct3d11) fn copy_texture_region_3d_impl(
        &mut self,
        (dest, dest_mip, origin): (&Texture3D, u32, [u32; 3]),
        (source, source_mip, region): (&Texture3D, u32, Option<TextureBox>),
        allow_overlap: bool,
    ) -> Result<()> {
        self.context.check_volume_copy(dest, source)?;
        self.record_work(Work::Transfer(Transfer::CopyVolumeRegion {
            destination: (dest.clone(), dest_mip, origin),
            source: (source.clone(), source_mip, region),
            allow_overlap,
        }))
    }

    pub fn resolve_texture_2d(
        &mut self,
        destination: (&Texture2D, u32, u32),
        source: (&Texture2D, u32, u32),
    ) -> Result<()> {
        self.resolve_texture_2d_format(destination, source, destination.0.format())
    }

    pub fn resolve_texture_2d_format(
        &mut self,
        destination: (&Texture2D, u32, u32),
        source: (&Texture2D, u32, u32),
        format: PixelFormat,
    ) -> Result<()> {
        let (to, dest_mip, dest_layer) = destination;
        let (from, src_mip, src_layer) = source;
        self.texture_pair(to, from)?;
        self.record_work(Work::Transfer(Transfer::Resolve(
            (to.clone(), dest_mip, dest_layer),
            (from.clone(), src_mip, src_layer),
            format,
        )))
    }

    pub fn generate_mips(&mut self, view: &ShaderResourceView) -> Result<()> {
        self.context.0.dxgi_device().check_live()?;
        if !self.context.0.same_object(&view.device()) {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.record_work(Work::Transfer(Transfer::GenerateMips(view.clone())))
    }

    pub fn clear_depth_stencil_view(
        &mut self,
        view: &DepthStencilView,
        depth: Option<f32>,
        stencil: Option<u8>,
    ) -> Result<()> {
        self.context.0.dxgi_device().check_live()?;
        view.validate_clear(&self.context.0, depth, stencil)?;
        if depth.is_none() && stencil.is_none() {
            return Ok(());
        }
        self.record_work(Work::Transfer(Transfer::ClearDepth(
            view.clone(),
            depth,
            stencil,
        )))
    }

    pub(in crate::direct3d11) fn clear_versioned_view(
        &mut self,
        target: ClearTarget,
        color: [f32; 4],
        rects: Option<Box<[SignedRect]>>,
    ) -> Result<()> {
        self.record_work(Work::Transfer(Transfer::ClearView(target, color, rects)))
    }

    pub(in crate::direct3d11) fn record_discard_hint(
        &mut self,
        target: DiscardTarget,
        rects: Option<Box<[SignedRect]>>,
    ) -> Result<()> {
        // A partial view must not enable NO_OVERWRITE on the entire resource.
        if let DiscardTarget::Resource(resource) = &target {
            return self.record_copy_intent(
                CopyIntent::Discard,
                DiscardKey::resource(resource),
                |context| context.record_work(Work::Transfer(Transfer::DiscardHint(target, rects))),
            );
        }
        self.record_work(Work::Transfer(Transfer::DiscardHint(target, rects)))
    }

    pub(in crate::direct3d11) fn record_copy_intent(
        &mut self,
        intent: CopyIntent,
        key: DiscardKey,
        record: impl FnOnce(&mut Self) -> Result<()>,
    ) -> Result<()> {
        match intent {
            CopyIntent::NoOverwrite if !self.discarded_transfers.contains(&key) => {
                return Err(Error::INVALID_ARGUMENT);
            }
            CopyIntent::Discard => self
                .discarded_transfers
                .try_reserve(1)
                .map_err(|_| Error::OUT_OF_MEMORY)?,
            _ => {}
        }
        record(self)?;
        if intent == CopyIntent::Discard {
            self.discarded_transfers.insert(key);
        }
        Ok(())
    }

    pub fn update_buffer_region(
        &mut self,
        buffer: &Buffer,
        offset: u32,
        bytes: &[u8],
    ) -> Result<()> {
        self.update_buffer_region_impl(buffer, offset, bytes, false)
    }

    pub(in crate::direct3d11) fn update_buffer_region_impl(
        &mut self,
        buffer: &Buffer,
        offset: u32,
        bytes: &[u8],
        revision1: bool,
    ) -> Result<()> {
        let bytes = buffer.capture_update_region(&self.context.0, offset, bytes, revision1)?;
        self.record_work(Work::Transfer(Transfer::UpdateBufferRegion(
            buffer.clone(),
            offset,
            bytes,
        )))
    }

    pub fn update_texture_3d(
        &mut self,
        texture: &Texture3D,
        mip: u32,
        region: Option<TextureBox>,
        data: VolumeData<'_>,
    ) -> Result<()> {
        let Some((region, data)) = texture.prepare_update(&self.context.0, mip, region, data)?
        else {
            return Ok(());
        };
        let data = data.data;
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(data.bytes.len())
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        bytes.extend_from_slice(data.bytes);
        self.record_work(Work::Transfer(Transfer::UpdateVolume(
            texture.clone(),
            mip,
            Some(region),
            bytes.into(),
            data.row_pitch,
            data.slice_pitch,
        )))
    }

    fn texture_pair(&self, destination: &Texture2D, source: &Texture2D) -> Result<()> {
        self.context.0.dxgi_device().check_live()?;
        if !self.context.0.same_object(&destination.device())
            || !self.context.0.same_object(&source.device())
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(())
    }
}

impl Transfer {
    pub(super) fn execute(
        &self,
        context: &ImmediateContext,
        renderer: &mut impl Renderer,
    ) -> Result<()> {
        match self {
            Self::CopyBuffer(destination, offset, source, bytes, allow_overlap) => context
                .copy_buffer_region_impl(
                    renderer,
                    destination,
                    *offset,
                    source,
                    bytes.clone(),
                    *allow_overlap,
                ),
            Self::CopyTexture(destination, source) => {
                context.copy_texture_2d(renderer, destination, source)
            }
            Self::CopyVolume(destination, source) => {
                context.copy_texture_3d(renderer, destination, source)
            }
            Self::CopyVolumeRegion {
                destination,
                source,
                allow_overlap,
            } => context.copy_texture_region_3d_impl(
                renderer,
                (&destination.0, destination.1, destination.2),
                (&source.0, source.1, source.2),
                *allow_overlap,
            ),
            Self::CopyTextureRegion {
                destination,
                source,
                allow_overlap,
            } => context.copy_texture_region_at_layer_impl(
                renderer,
                (&destination.0, destination.1, destination.2, destination.3),
                (&source.0, source.1, source.2, source.3),
                *allow_overlap,
            ),
            Self::Resolve(destination, source, format) => context.resolve_texture_2d_format(
                renderer,
                (&destination.0, destination.1, destination.2),
                (&source.0, source.1, source.2),
                *format,
            ),
            Self::GenerateMips(view) => context.generate_mips(renderer, view),
            Self::ClearDepth(view, depth, stencil) => {
                context.clear_depth_stencil_view(renderer, view, *depth, *stencil)
            }
            Self::ClearView(target, color, rects) => {
                target.clear(context, renderer, *color, rects.as_deref())
            }
            Self::DiscardHint(target, rects) => {
                target.execute(&context.device(), renderer, rects.as_deref())
            }
            Self::UpdateBufferRegion(buffer, offset, bytes) => {
                context.apply_update_region(renderer, buffer, *offset, bytes.clone())
            }
            Self::UpdateVolume(texture, mip, region, bytes, row_pitch, slice_pitch) => context
                .update_texture_3d(
                    renderer,
                    texture,
                    *mip,
                    *region,
                    VolumeData {
                        bytes,
                        row_pitch: *row_pitch,
                        slice_pitch: *slice_pitch,
                    },
                ),
            Self::DiscardVolume(mapping) => mapping.execute(context, renderer),
        }
    }
}
