mod draw_ids;
mod input;
mod pipeline;
mod uniforms;

use super::{Renderer, Resident, Result, attachment};
use crate::graphics::{
    RenderError,
    modern::{Draw, Pipeline, Viewport},
    programmable::IndexWidth,
};
use std::{
    collections::HashMap,
    ops::Range,
    rc::{Rc, Weak},
};

#[derive(Default)]
pub(super) struct State {
    pipelines: HashMap<pipeline::Key, pipeline::Cached>,
    pass: Option<Pass>,
    commands: Vec<Command>,
    recent: [Option<Rc<Bindings>>; 2],
    scanned: input::IndexBounds,
    uniforms: uniforms::Cache,
    draw_ids: draw_ids::Cache,
}

struct Pass {
    target: u64,
    color: Rc<Resident>,
    clear: Option<wgpu::Color>,
}

struct Binding {
    source: Weak<[u8]>,
    offset: u32,
    buffer: wgpu::Buffer,
}

impl Binding {
    fn matches(&self, data: &Rc<[u8]>, offset: u32) -> bool {
        self.offset == offset && std::ptr::addr_eq(self.source.as_ptr(), Rc::as_ptr(data))
    }

    fn slice(&self) -> wgpu::BufferSlice<'_> {
        self.buffer.slice(u64::from(self.offset)..)
    }
}

struct Bindings {
    key: pipeline::Key,
    owner: Weak<Pipeline>,
    pipeline: wgpu::RenderPipeline,
    streams: Vec<Binding>,
    index: Option<(Binding, IndexWidth)>,
    uniforms: Option<uniforms::Bindings>,
}

impl Bindings {
    fn matches(&self, key: pipeline::Key, draw: &Draw<'_>) -> bool {
        self.key == key
            && self
                .streams
                .iter()
                .zip(&draw.pipeline.inputs)
                .all(|(bound, input)| {
                    let stream = draw.streams[input.slot as usize].as_ref().unwrap();
                    bound.matches(&stream.data, stream.byte_offset)
                })
            && match (&self.index, draw.indices) {
                (None, None) => true,
                (Some((bound, width)), Some(index)) => {
                    *width == index.format && bound.matches(&index.data, index.byte_offset)
                }
                _ => false,
            }
            && self
                .uniforms
                .as_ref()
                .is_none_or(|uniforms| uniforms.matches(draw))
    }
}

struct Command {
    bindings: Rc<Bindings>,
    viewport: Viewport,
    range: Range<u32>,
    base_vertex: i32,
    instances: Range<u32>,
    ids: Option<Rc<draw_ids::Binding>>,
}

impl State {
    pub(super) fn pending_use(&self, image: u64) -> bool {
        self.pass.as_ref().is_some_and(|pass| pass.target == image)
    }

    pub(super) fn cached_pipelines(&self) -> usize {
        self.pipelines.len()
    }

    pub(super) fn prune_bindings(&mut self) {
        for recent in &mut self.recent {
            if recent.as_ref().is_some_and(|entry| {
                entry.owner.strong_count() == 0
                    || entry
                        .streams
                        .iter()
                        .any(|stream| stream.source.strong_count() == 0)
                    || entry
                        .index
                        .as_ref()
                        .is_some_and(|(index, _)| index.source.strong_count() == 0)
                    || entry
                        .uniforms
                        .as_ref()
                        .is_some_and(|uniforms| !uniforms.live())
            }) {
                *recent = None;
            }
        }
    }
}

impl Renderer {
    pub(super) fn render_modern(&mut self, draw: &Draw<'_>) -> Result<()> {
        self.live()?;
        if draw.target.leased() {
            return Err(RenderError::WouldBlock);
        }
        if draw.range.start > draw.range.end || draw.instances.start > draw.instances.end {
            return Err(RenderError::InvalidCall);
        }
        if draw.range.is_empty() || draw.instances.is_empty() {
            return Ok(());
        }
        if draw.pipeline.varying_count > self.limits.max_inter_stage_shader_variables {
            return Err(RenderError::Unsupported);
        }
        let strides = input::validate(draw, &self.limits, &mut self.modern.scanned)?;
        uniforms::validate(draw, &self.limits)?;
        let key = pipeline::Key::new(draw, strides);
        let target = draw.target.id();
        if !self.modern.pass.as_ref().is_some_and(|pass| {
            pass.target == target && pass.color.revision.get() == draw.target.revision()
        }) || self.modern.commands.len() >= 100_000
        {
            self.change_modern_target(draw)?;
        }
        self.modern
            .commands
            .try_reserve(1)
            .map_err(|_| RenderError::OutOfMemory)?;
        let bindings = if let Some(recent) = self
            .modern
            .recent
            .iter()
            .flatten()
            .find(|entry| entry.matches(key, draw))
        {
            recent.clone()
        } else {
            let new = Rc::new(self.modern_bindings(key, draw)?);
            self.modern.recent.rotate_right(1);
            self.modern.recent[0] = Some(new.clone());
            new
        };
        self.modern.commands.push(Command {
            bindings,
            viewport: draw.viewport,
            range: draw.range.clone(),
            base_vertex: draw.base_vertex,
            instances: draw.instances.clone(),
            ids: self.modern.draw_ids.record(
                &self.device,
                &self.limits,
                draw,
                &mut self.stats.geometry_bytes_uploaded,
            )?,
        });
        self.modern
            .pass
            .as_ref()
            .unwrap()
            .color
            .revision
            .set(draw.target.mark_gpu_write());
        Ok(())
    }

    fn change_modern_target(&mut self, draw: &Draw<'_>) -> Result<()> {
        let target = draw.target.id();
        let pending_clear = if self.commands.is_empty()
            && self.batch.as_ref().is_some_and(|batch| {
                batch.target == target
                    && batch.depth.is_none()
                    && batch.color.revision.get() == draw.target.revision()
            }) {
            self.batch.take()
        } else {
            self.flush()?;
            None
        };
        let (color, clear) = match pending_clear {
            Some(batch) => (batch.color, batch.color_clear),
            None => (self.realize(draw.target, false)?, None),
        };
        self.modern.pass = Some(Pass {
            target,
            color,
            clear,
        });
        Ok(())
    }

    fn modern_bindings(&mut self, key: pipeline::Key, draw: &Draw<'_>) -> Result<Bindings> {
        let (pipeline, constants) = self.modern.pipeline(key, draw.pipeline, &self.device)?;
        let mut buffer = |data: &Rc<[u8]>, offset| -> Result<Binding> {
            let buffer = self.bind_program_buffer(data)?;
            Ok(Binding {
                source: Rc::downgrade(data),
                offset,
                buffer,
            })
        };
        let streams = draw
            .pipeline
            .inputs
            .iter()
            .map(|input| {
                let stream = draw.streams[input.slot as usize].as_ref().unwrap();
                buffer(&stream.data, stream.byte_offset)
            })
            .collect::<Result<Vec<_>>>()?;
        let index = draw
            .indices
            .map(|indices| Ok((buffer(&indices.data, indices.byte_offset)?, indices.format)))
            .transpose()?;
        let uniforms = constants
            .as_ref()
            .map(|layout| {
                self.modern.uniforms.bind(
                    &self.device,
                    layout,
                    draw,
                    &mut self.stats.geometry_bytes_uploaded,
                )
            })
            .transpose()?;
        Ok(Bindings {
            key,
            owner: Rc::downgrade(draw.pipeline),
            pipeline,
            streams,
            index,
            uniforms,
        })
    }

    pub(super) fn flush_modern(&mut self) {
        let Some(batch) = self.modern.pass.take() else {
            return;
        };
        if self.modern.commands.is_empty() && batch.clear.is_none() {
            return;
        }
        self.modern.draw_ids.flush(&self.queue);
        let mut encoder = self.device.create_command_encoder(&Default::default());
        {
            let colors = [Some(attachment(&batch.color.gpu.view, batch.clear))];
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Direct3D modern draws"),
                color_attachments: &colors,
                ..Default::default()
            });
            let mut bindings = None;
            let mut pipeline = None;
            let mut streams = [None; input::INPUT_SLOTS];
            let mut index_binding = None;
            let mut constants = None;
            let mut ids = None;
            let mut viewport = None;
            for command in &self.modern.commands {
                if bindings != Some(Rc::as_ptr(&command.bindings)) {
                    let current = &command.bindings;
                    if pipeline != Some(&current.pipeline) {
                        pass.set_pipeline(&current.pipeline);
                        pipeline = Some(&current.pipeline);
                        constants = None;
                        ids = None;
                    }
                    for (slot, (stream, bound)) in
                        current.streams.iter().zip(&mut streams).enumerate()
                    {
                        let buffer = Some((&stream.buffer, stream.offset));
                        if *bound != buffer {
                            pass.set_vertex_buffer(slot as u32, stream.slice());
                            *bound = buffer;
                        }
                    }
                    if let Some((index, width)) = &current.index {
                        let buffer = Some((&index.buffer, index.offset, *width));
                        if index_binding != buffer {
                            pass.set_index_buffer(index.slice(), pipeline::index_format(*width));
                            index_binding = buffer;
                        }
                    }
                    if let Some(uniforms) = &current.uniforms
                        && constants != Some(&uniforms.group)
                    {
                        pass.set_bind_group(0, &uniforms.group, &[]);
                        constants = Some(&uniforms.group);
                    }
                    bindings = Some(Rc::as_ptr(current));
                }
                if viewport != Some(command.viewport) {
                    let v = command.viewport;
                    pass.set_viewport(v.x, v.y, v.width, v.height, v.near, v.far);
                    viewport = Some(v);
                }
                if let Some(binding) = &command.ids {
                    let current = Some(Rc::as_ptr(binding));
                    if ids != current {
                        pass.set_bind_group(1, &binding.group, &[binding.offset()]);
                        ids = current;
                    }
                }
                if command.bindings.index.is_some() {
                    pass.draw_indexed(
                        command.range.clone(),
                        command.base_vertex,
                        command.instances.clone(),
                    );
                } else {
                    pass.draw(command.range.clone(), command.instances.clone());
                }
            }
        }
        self.queue.submit([encoder.finish()]);
        self.stats.batches += 1;
        self.stats.render_passes += 1;
        self.stats.draws += self.modern.commands.len() as u64;
        self.modern.commands.clear();
        self.modern.prune_bindings();
        self.modern.draw_ids.retire();
    }
}
