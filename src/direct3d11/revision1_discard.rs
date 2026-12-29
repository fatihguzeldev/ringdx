//! Retain views, not their current back buffer or a recording-time upload.
//! Resolve each physical subresource at the ordered execution point.
use super::{Buffer, Device, Error, Result, TextureResource};
use crate::graphics::{Image, Rect, Renderer, SignedRect, modern::TextureAspect};
use std::ops::Range;

pub(super) enum DiscardTarget {
    Resource(TextureResource),
    Color(super::RenderTargetView),
    Depth(super::DepthStencilView),
    Sampled(super::ShaderResourceView),
    Storage(super::TextureUnorderedAccessView),
    Buffer(Buffer, Range<u32>, u32),
}

impl DiscardTarget {
    pub(super) fn buffer(
        buffer: Buffer,
        elements: Range<u32>,
        format: Option<crate::graphics::TypedFormat>,
    ) -> Result<Self> {
        let stride = format
            .map(|f| f.bytes_per_pixel())
            .or_else(|| buffer.layout().map(|l| l.stride()))
            .ok_or(Error::INVALID_ARGUMENT)?;
        Ok(Self::Buffer(buffer, elements, stride))
    }

    fn resource(&self) -> TextureResource {
        match self {
            Self::Resource(resource) => resource.clone(),
            Self::Color(view) => view.resource(),
            Self::Depth(view) => TextureResource::Texture2D(view.resource()),
            Self::Sampled(view) => view.resource(),
            Self::Storage(view) => view.resource(),
            Self::Buffer(buffer, ..) => TextureResource::Buffer(buffer.clone()),
        }
    }

    pub(super) fn validate(&self, device: &Device) -> Result<()> {
        super::revision1::discard_allowed(device, &self.resource())
    }

    pub(super) fn execute(
        &self,
        device: &Device,
        renderer: &mut impl Renderer,
        rects: Option<&[SignedRect]>,
    ) -> Result<()> {
        self.validate(device)?;
        match self.resource() {
            TextureResource::Texture1D(t) | TextureResource::Texture2D(t) => {
                t.check_keyed_access(true)?
            }
            TextureResource::Texture3D(t) => {
                t.1.check_keyed_access(device.context_state(), true)?
            }
            TextureResource::Buffer(b) if b.1.is_mapped() => return Err(Error::INVALID_CALL),
            _ => {}
        }
        let mut discard_images = |images: &[Image], aspect: Option<TextureAspect>| {
            for image in images {
                let mut discard = |region| renderer.discard_image_region(image, aspect, region);
                for_region(image.width(), image.height(), rects, &mut discard);
            }
        };
        match self {
            Self::Resource(TextureResource::Texture1D(t) | TextureResource::Texture2D(t)) => {
                discard_images(t.storage.levels(), None)
            }
            Self::Resource(TextureResource::Texture3D(t)) => discard_images(&t.1.levels, None),
            Self::Resource(TextureResource::Buffer(b)) => renderer
                .discard_buffer_region(&b.1.memory, b.1.base()..b.1.base() + b.desc().byte_width),
            Self::Color(v) if v.1.buffer().is_some() => {
                let a = v.1.buffer().unwrap();
                let start = a.bytes().start;
                let stride = a.format.bytes_per_pixel();
                for_region(a.image.width(), 1, rects, |r| {
                    renderer.discard_buffer_region(
                        &a.owner.memory,
                        start + r.left * stride..start + r.right * stride,
                    )
                });
            }
            Self::Color(v) => discard_images(v.1.images(), Some(TextureAspect::Color)),
            Self::Depth(v) => {
                for aspect in [TextureAspect::Depth, TextureAspect::Stencil] {
                    if !v.read_only().contains(aspect)
                        && (aspect == TextureAspect::Depth || v.1.image().format().has_stencil())
                    {
                        discard_images(v.1.images(), Some(aspect));
                    }
                }
            }
            Self::Sampled(v) => discard_images(v.1.levels(), Some(v.aspect())),
            Self::Storage(v) => discard_images(v.discard_images(), Some(TextureAspect::Color)),
            Self::Buffer(b, elements, stride) => {
                let start = b.1.base() + elements.start * stride;
                for_region(elements.len() as u32, 1, rects, |r| {
                    renderer.discard_buffer_region(
                        &b.1.memory,
                        start + r.left * stride..start + r.right * stride,
                    )
                });
            }
        }
        Ok(())
    }
}

fn for_region(
    width: u32,
    height: u32,
    rects: Option<&[SignedRect]>,
    mut discard: impl FnMut(Rect),
) {
    let Some(rects) = rects else {
        return discard(Rect {
            left: 0,
            top: 0,
            right: width,
            bottom: height,
        });
    };
    let bounds = SignedRect::new(
        0,
        0,
        width.min(i32::MAX as u32) as i32,
        height.min(i32::MAX as u32) as i32,
    );
    for r in rects.iter().filter_map(|r| r.intersection(bounds)) {
        discard(Rect {
            left: r.left as u32,
            top: r.top as u32,
            right: r.right as u32,
            bottom: r.bottom as u32,
        });
    }
}
