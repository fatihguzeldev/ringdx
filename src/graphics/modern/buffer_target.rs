use super::{BufferColorTarget, BufferMemory, Image, Predicate, Rect};
use crate::graphics::{RenderError, Renderer, TypedFormat};
use std::ops::Range;

impl TypedFormat {
    pub(crate) fn buffer_format(code: u32) -> Option<Self> {
        Self::BUFFER_VIEWS
            .iter()
            .map(|&(format, ..)| format)
            .find(|&format| format as u32 == code)
    }

    pub(crate) fn buffer_renderable(self) -> bool {
        self.buffer_view().is_some_and(|layout| {
            layout.writable() || matches!(self, Self::Bgra8Unorm | Self::Bgrx8Unorm)
        })
    }
}

impl BufferColorTarget {
    // Render targets are staged in separate images. Two placed views of one
    // allocation can therefore share a pass when their byte spans are disjoint.
    pub(crate) fn overlaps(&self, image: &Image, memory: &BufferMemory, range: Range<u32>) -> bool {
        self.buffer.id() == memory.id()
            && self.offset < range.end
            && self
                .offset
                .checked_add(image.width() * image.format().bytes_per_pixel())
                .is_none_or(|end| range.start < end)
    }

    pub(crate) fn clear(
        &self,
        renderer: &mut impl Renderer,
        format: TypedFormat,
        width: u32,
        color: [f32; 4],
        rects: &[Rect],
        predicate: Option<&Predicate>,
    ) -> Result<(), RenderError> {
        let (words, count) = format
            .buffer_view()
            .ok_or(RenderError::InvalidCall)?
            .clear_pattern(color.map(f32::to_bits), true);
        let stride = format.bytes_per_pixel();
        let bytes = self.offset..self.offset + width * stride;
        for range in buffer_clear_ranges(bytes, stride, rects) {
            renderer.clear_modern_buffer_pattern(
                &self.buffer,
                range,
                &words[..count],
                predicate,
            )?;
        }
        Ok(())
    }
}

/// Both callers have checked rectangle bounds against the one-row view.
pub(crate) fn buffer_clear_ranges(
    bytes: Range<u32>,
    stride: u32,
    rects: &[Rect],
) -> impl Iterator<Item = Range<u32>> {
    let start = bytes.start;
    rects.is_empty().then_some(bytes).into_iter().chain(
        rects
            .iter()
            .filter(|rect| rect.left < rect.right && rect.top < rect.bottom)
            .map(move |rect| start + rect.left * stride..start + rect.right * stride),
    )
}

#[test]
fn buffer_target_overlap_uses_physical_byte_spans_not_heap_identity() {
    use crate::graphics::PixelFormat;
    let memory = BufferMemory::zeroed(131072);
    let target = BufferColorTarget {
        buffer: memory.clone(),
        offset: 65536,
    };
    let image = Image::gpu_surface(4, 1, PixelFormat::Abgr8888).unwrap();
    assert!(!target.overlaps(&image, &memory, 0..65536));
    assert!(target.overlaps(&image, &memory, 65532..65540));
    assert!(target.overlaps(&image, &memory, 65548..65552));
    assert!(!target.overlaps(&image, &memory, 65552..131072));
    assert!(!target.overlaps(&image, &BufferMemory::zeroed(131072), 0..131072));
}
