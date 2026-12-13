//! A clear carries two independently created descriptors for the same view.
//! Resolve both on record, retaining the selected subresources in the stream.
use super::*;
use crate::{
    direct3d::d3d12::{
        CommandList, QueueType, ResourceState, commands::Command, state::GroupStates,
        texture::Color,
    },
    graphics::{Image, PixelFormat, Rect, Renderer, modern::Predicate},
};

#[derive(Clone, Copy)]
pub(crate) enum UavResource<'a> {
    Feedback(&'a feedback::Map),
    Buffer(&'a Buffer),
    Texture(&'a Texture),
}

#[derive(PartialEq)]
enum Layout {
    Buffer(Range<u32>, u32, Option<TypedFormat>),
    Texture(SampleRange),
    Feedback(Option<*const Color>),
}

impl Descriptor {
    fn layout(&self, resource: UavResource<'_>) -> Result<Layout> {
        match (&self.0, resource) {
            (View::Feedback { map, paired }, UavResource::Feedback(m))
                if map.as_ptr() == Rc::as_ptr(&m.0) =>
            {
                let texture = paired.as_ref().map(WeakTexture::upgrade).transpose()?;
                Ok(Layout::Feedback(
                    texture.as_ref().map(|t| Rc::as_ptr(&t.color)),
                ))
            }
            (
                View::Buffer {
                    read_mapping: None,
                    resource: Some(view),
                    range,
                    stride,
                    format,
                    ..
                },
                UavResource::Buffer(buffer),
            ) if view.upgrade()?.same_object(buffer) => {
                Ok(Layout::Buffer(range.clone(), *stride, *format))
            }
            (
                View::Texture {
                    write: true,
                    resource: view,
                    range,
                },
                UavResource::Texture(texture),
            ) if view.upgrade()?.same_object(texture) => Ok(Layout::Texture(*range)),
            _ => Err(Error::INVALID_ARGUMENT),
        }
    }
}

enum Target {
    Feedback(feedback::Map),
    Buffer(Buffer, Range<u32>, u32),
    Texture(Rc<[Rc<Color>]>, Box<[Image]>),
}

pub(in crate::direct3d::d3d12) struct Clear {
    target: Target,
    heap: Rc<crate::graphics::AllocationCharge>,
    pattern: [u32; 4],
    words: usize,
    rects: Vec<Rect>,
}

impl CommandList {
    pub(crate) fn clear_uav(
        &mut self,
        descriptors: [&Descriptor; 2],
        heap: Rc<crate::graphics::AllocationCharge>,
        resource: UavResource<'_>,
        mut values: [u32; 4],
        float: bool,
        mut rects: Vec<Rect>,
    ) -> Result<()> {
        let layout = descriptors[0].layout(resource)?;
        if !matches!(self.kind(), QueueType::Direct | QueueType::Compute)
            || layout != descriptors[1].layout(resource)?
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let (target, format, width, height) = match (resource, layout) {
            (UavResource::Feedback(map), Layout::Feedback(_))
                if map.device().same_device(self.device()) && !float =>
            {
                // Opaque clears ignore the supplied values and rectangles.
                rects.clear();
                values[0] = if map.description().min_mip() { 255 } else { 0 };
                (Target::Feedback(map.clone()), None, 0, 0)
            }
            (UavResource::Buffer(b), Layout::Buffer(bytes, stride, format))
                if b.device().same_device(self.device()) =>
            {
                let stride = format.map_or(stride.max(4), TypedFormat::bytes_per_pixel);
                let size = bytes.end - bytes.start;
                let start = b.offset(bytes.start, size)?;
                (
                    Target::Buffer(b.clone(), start..start + size, stride),
                    format,
                    size / stride,
                    1,
                )
            }
            (UavResource::Texture(t), Layout::Texture(range))
                if t.dxgi_device().same_device(self.device()) && range.levels == 1 =>
            {
                let format = match t.format() {
                    PixelFormat::Typed(f) => f,
                    PixelFormat::Abgr8888 => TypedFormat::Rgba8Unorm,
                    PixelFormat::Rg8Unorm => TypedFormat::Rg8Unorm,
                    PixelFormat::R8Unorm => TypedFormat::R8Unorm,
                    PixelFormat::A8Unorm => {
                        values[0] = values[3];
                        TypedFormat::R8Unorm
                    }
                    _ => return Err(Error::UNSUPPORTED),
                };
                let planes = t.sample_planes(range)?;
                let images = planes.iter().map(|p| p.image.clone()).collect();
                let [width, height, _] = t.layout().extent(range.mip);
                (Target::Texture(planes, images), Some(format), width, height)
            }
            _ => return Err(Error::INVALID_ARGUMENT),
        };
        if rects
            .iter()
            .any(|r| r.left > r.right || r.right > width || r.top > r.bottom || r.bottom > height)
            || float && format.is_none_or(TypedFormat::is_integer)
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let (pattern, words) = if let Some(format) = format {
            format
                .buffer_view()
                .ok_or(Error::UNSUPPORTED)?
                .clear_pattern(values, float)
        } else {
            ([values[0], 0, 0, 0], 1)
        };
        if !rects.is_empty() {
            rects.retain(|r| r.left < r.right && r.top < r.bottom);
            if rects.is_empty() {
                return Ok(());
            }
        }
        self.record(Ok(Command::ClearUav(Clear {
            target,
            heap,
            pattern,
            words,
            rects,
        })));
        Ok(())
    }
}

impl Clear {
    pub(in crate::direct3d::d3d12) fn validate<'a>(
        &'a self,
        states: &mut GroupStates<'a>,
    ) -> Result<()> {
        if !self.heap.resident() {
            return Err(Error::INVALID_CALL);
        }
        match &self.target {
            Target::Feedback(m) => m
                .states()
                .iter()
                .try_for_each(|s| states.access(s, ResourceState::UNORDERED_ACCESS)),
            Target::Buffer(b, ..) => states.access_buffer(b, ResourceState::UNORDERED_ACCESS),
            Target::Texture(planes, _) => planes.iter().try_for_each(|plane| {
                states.access(&plane.tracking, ResourceState::UNORDERED_ACCESS)
            }),
        }
    }
    pub(in crate::direct3d::d3d12) fn encode(
        &self,
        renderer: &mut impl Renderer,
        predicate: Option<&Predicate>,
    ) -> Result<()> {
        let pattern = &self.pattern[..self.words];
        match &self.target {
            Target::Feedback(m) => renderer.clear_modern_buffer_pattern(
                m.memory(),
                0..m.memory().size(),
                pattern,
                predicate,
            )?,
            Target::Texture(_, images) => renderer.clear_modern_texture_pattern_rects(
                images,
                pattern,
                predicate,
                &self.rects,
            )?,
            Target::Buffer(buffer, range, stride) => {
                let mut clear = |bytes| {
                    renderer.clear_modern_buffer_pattern(buffer.memory(), bytes, pattern, predicate)
                };
                if self.rects.is_empty() {
                    clear(range.clone())?;
                } else {
                    for rect in &self.rects {
                        clear(range.start + rect.left * stride..range.start + rect.right * stride)?;
                    }
                }
            }
        }
        Ok(())
    }
}
