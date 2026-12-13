//! The public subresource indices and rectangles live in decoded space.
//! MinMip flattens one whole mip chain into a single array slice.
use super::*;
use crate::{
    direct3d::d3d12::{
        HeapType, ResourceState as S,
        feedback::{Description, Map},
        state::GroupStates,
    },
    graphics::{
        BlitCompletion, BufferImageCopy, Renderer,
        modern::{BufferMemory, FeedbackPlane, FeedbackTranscode, Predicate},
    },
};

pub(crate) enum Decoded<'a> {
    Texture(&'a Texture),
    Buffer(&'a Buffer),
}

pub(crate) struct Region {
    pub map_index: u32,
    pub decoded_index: u32,
    pub source: Option<Rect>,
    pub origin: [u32; 2],
    pub encode: bool,
}

enum Bytes {
    Texture(Rc<Color>, BufferImageCopy),
    Buffer(Buffer, u32),
}

pub(in crate::direct3d::d3d12) struct Transcode {
    map: Map,
    states: std::ops::Range<usize>,
    plane: FeedbackPlane,
    decoded: Bytes,
    encode: bool,
}

impl CommandList {
    pub(crate) fn uav_feedback_barrier(&mut self, map: &Map) {
        if self.device().same_device(map.device()) {
            self.uav_barrier(None);
        } else {
            self.defer_error(Error::INVALID_ARGUMENT);
        }
    }

    pub(crate) fn transition_feedback(
        &mut self,
        map: &Map,
        index: u32,
        before: S,
        after: S,
        transition: Transition,
    ) {
        if index == u32::MAX {
            for i in 0..map.states().len() {
                self.barrier(
                    Resource::Feedback(map.clone(), i),
                    before,
                    after,
                    transition,
                );
            }
        } else if index < map.states().len() as u32 {
            self.barrier(
                Resource::Feedback(map.clone(), index as usize),
                before,
                after,
                transition,
            );
        } else {
            self.defer_error(Error::INVALID_ARGUMENT);
        }
    }
    pub(crate) fn copy_feedback(&mut self, dest: &Map, source: &Map) {
        self.record(
            if self.kind() != QueueType::Bundle
                && dest.device().same_device(self.device())
                && source.device().same_device(self.device())
                && dest.description().compatible(source.description())
                && dest.memory().id() != source.memory().id()
            {
                Ok(Command::FeedbackCopy(dest.clone(), source.clone()))
            } else {
                Err(Error::INVALID_ARGUMENT)
            },
        );
    }

    pub(crate) fn transcode_feedback(
        &mut self,
        map: &Map,
        decoded: Decoded<'_>,
        region: Region,
    ) -> Result<()> {
        if self.kind() != QueueType::Direct || !self.device().same_device(map.device()) {
            return Err(Error::INVALID_ARGUMENT);
        }
        let desc = map.description();
        let shape = desc.shape;
        let min = desc.min_mip();
        let mips = desc.decoded_mips();
        let [w, h] = desc.extent(0);
        match decoded {
            Decoded::Texture(t) => {
                let d = t.layout();
                if !self.device().same_device(t.dxgi_device())
                    || d.dimension != 3
                    || t.dxgi_format() != 62
                    || t.sample_count() != 1
                    || d.layers != shape.layers
                    || d.mips != mips
                    || d.width < w
                    || d.height < h
                {
                    return Err(Error::INVALID_ARGUMENT);
                }
            }
            Decoded::Buffer(b)
                if min
                    && shape.layers == 1
                    && b.size() >= w * h
                    && b.device().same_device(self.device())
                    && b.heap_type() == HeapType::Default
                    && region.origin == [0, 0] => {}
            _ => return Err(Error::INVALID_ARGUMENT),
        }
        let all = region.map_index == u32::MAX && region.decoded_index == u32::MAX;
        if all && (region.source.is_some() || region.origin != [0, 0])
            || min && (region.source.is_some() || region.map_index != u32::MAX)
            || !min && region.map_index != region.decoded_index
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let range = if all {
            0..mips * shape.layers
        } else if region.decoded_index < mips * shape.layers {
            region.decoded_index..region.decoded_index + 1
        } else {
            return Err(Error::INVALID_ARGUMENT);
        };
        for index in range {
            let job = Transcode::build(map, desc, &decoded, index, &region)?;
            self.record(Ok(Command::Transcode(Box::new(job))));
        }
        Ok(())
    }
}

impl Transcode {
    fn build(
        map: &Map,
        d: Description,
        decoded: &Decoded<'_>,
        index: u32,
        r: &Region,
    ) -> Result<Self> {
        let mip = index % d.decoded_mips();
        let layer = index / d.decoded_mips();
        let [width, height] = d.extent(mip);
        let source = r.source.unwrap_or(Rect {
            left: 0,
            top: 0,
            right: width,
            bottom: height,
        });
        if source.right <= source.left || source.bottom <= source.top {
            return Err(Error::INVALID_ARGUMENT);
        }
        let extent = [source.right - source.left, source.bottom - source.top];
        let [mut origin, mut linear] = [[source.left, source.top], r.origin];
        if r.encode {
            std::mem::swap(&mut origin, &mut linear);
        }
        let end = |i: u32, n: u32| i.checked_add(n).ok_or(Error::INVALID_ARGUMENT);
        if end(origin[0], extent[0])? > width || end(origin[1], extent[1])? > height {
            return Err(Error::INVALID_ARGUMENT);
        }
        let decoded = match decoded {
            Decoded::Buffer(buffer) => {
                Bytes::Buffer((*buffer).clone(), buffer.offset(0, width * height)?)
            }
            Decoded::Texture(texture) => {
                let color = texture.subresource(index)?.color;
                let layout = BufferImageCopy {
                    offset: 0,
                    pitch: extent[0].next_multiple_of(256),
                    region: Rect {
                        left: linear[0],
                        top: linear[1],
                        right: end(linear[0], extent[0])?,
                        bottom: end(linear[1], extent[1])?,
                    },
                    to_image: !r.encode,
                };
                layout
                    .byte_len(&color.image)
                    .ok_or(Error::INVALID_ARGUMENT)?;
                Bytes::Texture(color, layout)
            }
        };
        let states = if d.min_mip() {
            layer * d.shape.mips..(layer + 1) * d.shape.mips
        } else {
            index..index + 1
        };
        let (byte_offset, byte_pitch) = match &decoded {
            Bytes::Texture(_, layout) => (0, layout.pitch),
            Bytes::Buffer(b, start) if b.memory().tiled_resource().is_none() => (*start, width),
            Bytes::Buffer(..) => (0, width),
        };
        Ok(Self {
            map: map.clone(),
            states: states.start as usize..states.end as usize,
            plane: FeedbackPlane {
                map_word: d.word_offset(layer, mip),
                map_pitch: width,
                map_origin: origin,
                byte_offset,
                byte_pitch,
                extent,
                min_mip: d.min_mip(),
            },
            decoded,
            encode: r.encode,
        })
    }
    pub(in crate::direct3d::d3d12) fn preflight<'a>(
        &'a self,
        renderer: &impl Renderer,
        states: &mut GroupStates<'a>,
    ) -> Result<()> {
        if !renderer.supports_feedback_transcode(self.plane) {
            return Err(Error::UNSUPPORTED);
        }
        let (opaque, decoded) = if self.encode {
            (S::RESOLVE_DEST, S::RESOLVE_SOURCE)
        } else {
            (S::RESOLVE_SOURCE, S::RESOLVE_DEST)
        };
        for state in &self.map.states()[self.states.clone()] {
            states.access(state, opaque)?;
        }
        match &self.decoded {
            Bytes::Buffer(b, start) => states.access_buffer_range(
                b,
                decoded,
                *start..start + self.plane.extent[0] * self.plane.extent[1],
            ),
            Bytes::Texture(t, _) => states.access(&t.tracking, decoded),
        }
    }
    pub(in crate::direct3d::d3d12) fn encode<R: Renderer>(
        &self,
        renderer: &mut R,
        predicate: Option<&Predicate>,
        deliver: &mut impl FnMut(BlitCompletion),
    ) -> Result<()> {
        let run = |renderer: &mut R, decoded: &BufferMemory| {
            renderer.transcode_feedback(
                FeedbackTranscode {
                    map: self.map.memory(),
                    decoded,
                    plane: self.plane,
                    encode: self.encode,
                },
                predicate,
            )
        };
        match &self.decoded {
            Bytes::Texture(t, layout) => {
                let scratch = BufferMemory::zeroed(layout.pitch * self.plane.extent[1]);
                if self.encode || predicate.is_some() {
                    renderer.copy_buffer_image(
                        &scratch,
                        &t.image,
                        BufferImageCopy {
                            to_image: false,
                            ..*layout
                        },
                    )?;
                }
                run(renderer, &scratch)?;
                if !self.encode {
                    renderer.copy_buffer_image(&scratch, &t.image, *layout)?;
                }
            }
            Bytes::Buffer(b, start) => {
                let len = self.plane.extent[0] * self.plane.extent[1];
                if b.memory().tiled_resource().is_some() {
                    let scratch = BufferMemory::zeroed(len);
                    if self.encode || predicate.is_some() {
                        renderer.copy_modern_buffer(b.memory(), *start, &scratch, 0, len)?;
                    }
                    run(renderer, &scratch)?;
                    if !self.encode {
                        renderer.copy_modern_buffer(&scratch, 0, b.memory(), *start, len)?;
                    }
                } else {
                    run(renderer, b.memory())?;
                }
                if !self.encode {
                    b.publish_mapped(renderer, *start..start + len, deliver)?;
                }
            }
        }
        Ok(())
    }
}
