use super::{
    AttachmentResource, AttachmentState, Buffer, BufferBind, Device, Error, FeatureLevel,
    RenderTargetView, Result, queries::FORMAT_RENDER_TARGET, resources::BufferStorage,
};
use crate::graphics::{
    Image, PixelFormat, TypedFormat,
    modern::{BufferColorTarget, DepthReadOnly, TextureDimension},
};
use std::{ops::Range, rc::Rc};

pub(super) struct Attachment {
    pub(super) owner: Rc<BufferStorage>,
    pub(super) target: BufferColorTarget,
    pub(super) image: Image,
    pub(super) format: TypedFormat,
}

impl Attachment {
    pub(super) fn bytes(&self) -> Range<u32> {
        let start = self.target.offset;
        start..start + self.image.width() * self.format.bytes_per_pixel()
    }

    pub(super) fn overlaps(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.owner, &other.owner) && {
            let a = self.bytes();
            let b = other.bytes();
            a.start < b.end && b.start < a.end
        }
    }
}

impl Device {
    pub fn create_buffer_render_target_view(
        &self,
        buffer: &Buffer,
        format: TypedFormat,
        elements: Range<u32>,
    ) -> Result<RenderTargetView> {
        self.dxgi_device().check_live()?;
        let caps = self.context_state().limits;
        let max_width = self
            .feature_level()
            .map_or(16_384, |level| level.minimum_limits().texture_2d);
        let width = elements.end.saturating_sub(elements.start);
        let stride = format.bytes_per_pixel();
        if !self.same_object(&buffer.0)
            || !buffer.desc().bind.contains(BufferBind::RENDER_TARGET)
            || width == 0
            || width > max_width.min(caps.texture_2d)
            || elements.end > buffer.desc().byte_width / stride
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        if self
            .feature_level()
            .is_some_and(|level| level < FeatureLevel::Level10_0)
            || format.buffer_view().is_none_or(|layout| {
                !layout.writable()
                    && !matches!(format, TypedFormat::Bgra8Unorm | TypedFormat::Bgrx8Unorm)
            })
            || self.check_format_support(format as u32)? & FORMAT_RENDER_TARGET == 0
        {
            return Err(Error::UNSUPPORTED);
        }
        let image = Image::gpu_surface_with_samples(width, 1, PixelFormat::Typed(format), 1)
            .map_err(super::texture::image_error)?;
        Ok(RenderTargetView(
            self.clone(),
            Rc::new(AttachmentState {
                resource: AttachmentResource::Buffer(Attachment {
                    owner: buffer.1.clone(),
                    target: BufferColorTarget {
                        buffer: buffer.1.memory.clone(),
                        offset: elements.start * stride,
                    },
                    image,
                    format,
                }),
                mip: 0,
                layers: 0..1,
                dimension: TextureDimension::D1,
                read_only: DepthReadOnly::default(),
                interpretation: None,
            }),
        ))
    }
}
