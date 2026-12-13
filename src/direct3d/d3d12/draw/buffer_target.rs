//! CPU descriptors carry only checked layout and a lazy staging image.
//! Recording an OM binding or clear retains the actual buffer generation.
use super::*;
use crate::graphics::{Image, Rect, TypedFormat, modern::BufferColorTarget};

#[derive(Clone)]
pub(crate) struct BufferTargetRange {
    image: Image,
    format: TypedFormat,
    pixel: PixelFormat,
    offset: u32,
}

struct Target {
    buffer: Buffer,
    view: BufferTargetRange,
    output: BufferColorTarget,
}

#[derive(Clone)]
pub struct BufferRenderTarget(Rc<Target>);

impl Device {
    pub fn create_buffer_render_target_view(
        &self,
        buffer: &Buffer,
        format: TypedFormat,
        elements: Range<u32>,
    ) -> Result<BufferRenderTarget> {
        Ok(self
            .buffer_target_range(buffer, format, elements)?
            .bind(buffer))
    }

    pub(crate) fn buffer_target_range(
        &self,
        buffer: &Buffer,
        format: TypedFormat,
        elements: Range<u32>,
    ) -> Result<BufferTargetRange> {
        self.check_live()?;
        let stride = format.bytes_per_pixel();
        let width = elements.end.saturating_sub(elements.start);
        if !self.dxgi_device().same_device(buffer.device())
            || buffer.flags() & 1 == 0
            || width == 0
            || width > self.limits().texture_2d.min(16_384)
            || elements.end > buffer.size() / stride
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let pixel = modern::pixel_format(format as u32).ok_or(Error::UNSUPPORTED)?;
        if !format.buffer_renderable() || !self.texture_support(pixel).render_target {
            return Err(Error::UNSUPPORTED);
        }
        Ok(BufferTargetRange {
            // Buffer imports and exports copy bytes directly. Keep the DXGI
            // layout here even when display surfaces use a different order.
            image: Image::gpu_surface(width, 1, PixelFormat::Typed(format))
                .map_err(|_| Error::OUT_OF_MEMORY)?,
            pixel,
            format,
            offset: buffer.offset(elements.start * stride, width * stride)?,
        })
    }
}

impl BufferTargetRange {
    pub(crate) fn bind(self, buffer: &Buffer) -> BufferRenderTarget {
        BufferRenderTarget(Rc::new(Target {
            buffer: buffer.clone(),
            output: BufferColorTarget {
                buffer: buffer.memory().clone(),
                offset: self.offset,
            },
            view: self,
        }))
    }
}

impl BufferRenderTarget {
    pub(super) fn output(&self) -> &BufferColorTarget {
        &self.0.output
    }

    pub(super) fn image(&self) -> &Image {
        &self.0.view.image
    }

    pub(super) fn pixel_format(&self) -> PixelFormat {
        self.0.view.pixel
    }

    pub(super) fn buffer(&self) -> &Buffer {
        &self.0.buffer
    }

    fn bytes(&self) -> Range<u32> {
        let start = self.0.view.offset;
        start..start + self.image().width() * self.0.view.format.bytes_per_pixel()
    }

    pub(super) fn overlaps(&self, other: &Self) -> bool {
        self.output()
            .overlaps(self.image(), &other.output().buffer, other.bytes())
    }

    pub(in crate::direct3d::d3d12) fn validate<'a>(
        &'a self,
        states: &mut GroupStates<'a>,
    ) -> Result<()> {
        states.access_buffer_range(self.buffer(), S::RENDER_TARGET, self.bytes())
    }

    pub(in crate::direct3d::d3d12) fn clear(
        &self,
        renderer: &mut impl Renderer,
        color: [f32; 4],
        rects: &[Rect],
        predicate: Option<&modern::Predicate>,
    ) -> Result<()> {
        Ok(self.output().clear(
            renderer,
            self.0.view.format,
            self.image().width(),
            color,
            rects,
            predicate,
        )?)
    }
}

impl CommandList {
    pub fn set_buffer_render_targets(&mut self, views: &[BufferRenderTarget]) {
        if views.len() > modern::COLOR_TARGET_SLOTS {
            return self.record(Err(Error::INVALID_ARGUMENT));
        }
        self.set_attachments(views.iter().cloned().map(Attachment::from).collect(), None);
    }

    pub fn clear_buffer_render_target(&mut self, view: &BufferRenderTarget, color: [f32; 4]) {
        self.clear_buffer_target_rects(view, color, Rc::default());
    }

    pub(super) fn clear_buffer_target_rects(
        &mut self,
        view: &BufferRenderTarget,
        color: [f32; 4],
        rects: Rc<[Rect]>,
    ) {
        self.record(
            if self.kind() == QueueType::Direct && self.device().same_device(view.buffer().device())
            {
                Ok(Command::ClearBufferTarget(view.clone(), color, rects))
            } else {
                Err(Error::INVALID_ARGUMENT)
            },
        );
    }
}
