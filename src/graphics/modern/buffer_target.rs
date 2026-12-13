use super::{BufferColorTarget, Predicate, Rect};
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
