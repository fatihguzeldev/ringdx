use super::{
    Adjacency, BlendState, Buffer, BufferShaderResourceView, BufferUnorderedAccessView,
    ClassInstance, ComputeShader, DepthStencilState, DepthStencilView, Device, DomainShader, Error,
    EventQuery, FeatureLevel, GeometryShader, HullShader, ImmediateContext, InputLayout,
    OcclusionPredicate, OcclusionQuery, PixelShader, RasterizerState, RenderTargetView, Result,
    SamplerState, ShaderResourceView, StreamOutputStatisticsQuery, Texture2D, TextureData,
    TextureResource, TextureUnorderedAccessView, TimestampDisjointQuery, TimestampQuery,
    VertexShader,
    context::{Bindings, ContextState, OutputTargets, OutputUavRange, draw_range},
    queries::Predication,
    resources::BufferStorage,
    stream_output,
    texture::TextureUpdate,
};
use crate::{
    graphics::{
        CommandAnnotation, Cull, Rect, Renderer, SignedRect,
        modern::{BufferMemory, InputTopology, Viewport},
        programmable::{Assembly, IndexWidth},
    },
    shaders::{ShaderStage, dxbc::ResourceStage},
};
use std::{collections::HashSet, ops::Range, rc::Rc};

mod transfers;
use transfers::Transfer;

use super::compute::UavClear;

enum Command {
    Execute(Rc<Bindings>, Work),
    Annotation(CommandAnnotation),
    Event(EventQuery),
    Timestamp(TimestampQuery),
    BeginTimestampDisjoint(TimestampDisjointQuery),
    EndTimestampDisjoint(TimestampDisjointQuery),
    BeginOcclusion(OcclusionPredicate),
    EndOcclusion(OcclusionPredicate),
    BeginCountedOcclusion(OcclusionQuery),
    EndCountedOcclusion(OcclusionQuery),
    BeginStreamOutputStatistics(StreamOutputStatisticsQuery),
    EndStreamOutputStatistics(StreamOutputStatisticsQuery),
    BeginPipelineStatistics(super::PipelineStatisticsQuery),
    EndPipelineStatistics(super::PipelineStatisticsQuery),
    StreamOutputs(stream_output::Targets),
    Predication(Predication),
    UavCounter(BufferMemory, u32),
    ResourceMinLod(TextureResource, f32),
    Tiles(super::TileCommand),
}

enum Work {
    Transfer(Transfer),
    ClearBufferUav(BufferUnorderedAccessView, UavClear),
    ClearTextureUav(TextureUnorderedAccessView, UavClear),
    CopyStructureCount(Buffer, u32, BufferUnorderedAccessView),
    Clear(RenderTargetView, [f32; 4]),
    UpdateBuffer(Buffer, Rc<[u8]>),
    UpdateTexture(TextureUpdate),
    Draw {
        range: Range<u32>,
        base_vertex: Option<i32>,
        instances: Range<u32>,
    },
    Dispatch([u32; 3]),
    DrawAuto,
    DispatchIndirect(Rc<BufferStorage>, u32),
    DrawIndirect(IndirectWork),
}

struct IndirectWork {
    arguments: Rc<BufferStorage>,
    offset: u32,
    indexed: bool,
}

pub struct DeferredContext {
    context: ImmediateContext,
    snapshot: Option<Rc<Bindings>>,
    commands: Vec<Command>,
    discarded_transfers: HashSet<super::revision1::DiscardKey>,
    open_predicates: Vec<OcclusionPredicate>,
    open_counted: Vec<OcclusionQuery>,
    open_stream_statistics: Vec<StreamOutputStatisticsQuery>,
    open_pipeline_statistics: Vec<super::PipelineStatisticsQuery>,
    open_disjoint: Vec<TimestampDisjointQuery>,
    predicate_starts: Vec<usize>,
    counted_starts: Vec<usize>,
    stream_statistics_starts: Vec<usize>,
    pipeline_statistics_starts: Vec<usize>,
    disjoint_starts: Vec<usize>,
}

struct Recording {
    device: Device,
    level: Option<FeatureLevel>,
    commands: Vec<Command>,
    predicate_starts: Vec<usize>,
    counted_starts: Vec<usize>,
    stream_statistics_starts: Vec<usize>,
    pipeline_statistics_starts: Vec<usize>,
    disjoint_starts: Vec<usize>,
}

#[derive(Clone)]
pub struct CommandList(Rc<Recording>);

impl Device {
    pub fn create_deferred_context(&self) -> Result<DeferredContext> {
        self.dxgi_device().check_live()?;
        Ok(DeferredContext {
            context: ImmediateContext(
                self.clone(),
                Rc::new(ContextState::new(self.context_state().limits)),
            ),
            snapshot: None,
            commands: Vec::new(),
            discarded_transfers: HashSet::new(),
            open_predicates: Vec::new(),
            open_counted: Vec::new(),
            open_stream_statistics: Vec::new(),
            open_pipeline_statistics: Vec::new(),
            open_disjoint: Vec::new(),
            predicate_starts: Vec::new(),
            counted_starts: Vec::new(),
            stream_statistics_starts: Vec::new(),
            pipeline_statistics_starts: Vec::new(),
            disjoint_starts: Vec::new(),
        })
    }
}

impl DeferredContext {
    pub(super) fn record_annotation(&mut self, annotation: CommandAnnotation) -> Result<()> {
        self.context.0.dxgi_device().check_live()?;
        let depth = self.context.context_state().annotation_depth.get();
        if let Some(next) = super::annotations::annotation_depth(depth, &annotation) {
            self.record(Command::Annotation(annotation))?;
            self.context.context_state().annotation_depth.set(next);
        }
        Ok(())
    }

    pub fn record_tile_command(&mut self, command: super::TileCommand) -> Result<()> {
        command.validate_device(&self.device())?;
        self.record(Command::Tiles(command))
    }

    pub(super) fn state_context(&self) -> &ImmediateContext {
        &self.context
    }

    pub fn device(&self) -> Device {
        self.context.device()
    }

    pub fn viewports(&self) -> Rc<[Viewport]> {
        self.context.viewports()
    }

    pub fn scissor_rects(&self) -> Rc<[SignedRect]> {
        self.context.scissor_rects()
    }

    pub fn clear_render_target_view(
        &mut self,
        target: &RenderTargetView,
        color: [f32; 4],
    ) -> Result<()> {
        self.context.0.dxgi_device().check_live()?;
        if !self.context.0.same_object(&target.0) {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.record_work(Work::Clear(target.clone(), color))
    }

    pub fn update_buffer(&mut self, buffer: &Buffer, bytes: &[u8]) -> Result<()> {
        let snapshot = buffer.capture_update(&self.context.0, bytes)?;
        self.record_work(Work::UpdateBuffer(buffer.clone(), snapshot))
    }

    pub fn update_texture_2d(
        &mut self,
        texture: &Texture2D,
        mip: u32,
        region: Option<Rect>,
        data: TextureData<'_>,
    ) -> Result<()> {
        self.update_texture_2d_at_layer(texture, mip, 0, region, data)
    }

    pub fn update_texture_2d_at_layer(
        &mut self,
        texture: &Texture2D,
        mip: u32,
        layer: u32,
        region: Option<Rect>,
        data: TextureData<'_>,
    ) -> Result<()> {
        if let Some(update) =
            TextureUpdate::capture(&self.context.0, texture, mip, layer, region, data)?
        {
            self.record_work(Work::UpdateTexture(update))?;
        }
        Ok(())
    }

    fn record(&mut self, command: Command) -> Result<()> {
        self.commands
            .try_reserve(1)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        self.commands.push(command);
        Ok(())
    }

    pub fn set_resource_min_lod(&mut self, texture: &TextureResource, lod: f32) -> Result<()> {
        self.context.check_resource_min_lod(texture, lod)?;
        self.record(Command::ResourceMinLod(texture.clone(), lod))
    }

    pub fn resource_min_lod(&self, texture: &TextureResource) -> Result<f32> {
        let current = self.context.resource_min_lod(texture)?;
        Ok(self
            .commands
            .iter()
            .rev()
            .find_map(|command| match command {
                Command::ResourceMinLod(resource, lod) if resource.same_allocation(texture) => {
                    Some(*lod)
                }
                _ => None,
            })
            .unwrap_or(current))
    }

    pub fn end_event(&mut self, event: &EventQuery) -> Result<()> {
        self.context.check_event_query(event)?;
        self.record(Command::Event(event.clone()))
    }

    pub fn end_timestamp(&mut self, query: &TimestampQuery) -> Result<()> {
        self.context.check_timestamp_query(query)?;
        self.record(Command::Timestamp(query.clone()))
    }

    pub fn begin_timestamp_disjoint(&mut self, query: &TimestampDisjointQuery) -> Result<()> {
        self.context.check_timestamp_disjoint_query(query)?;
        if self
            .open_disjoint
            .iter()
            .any(|open| open.same_object(query))
        {
            return Err(Error::INVALID_CALL);
        }
        self.open_disjoint
            .try_reserve(1)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        self.disjoint_starts
            .try_reserve(1)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        let start = self.commands.len();
        self.record(Command::BeginTimestampDisjoint(query.clone()))?;
        self.disjoint_starts.push(start);
        self.open_disjoint.push(query.clone());
        Ok(())
    }

    pub fn end_timestamp_disjoint(&mut self, query: &TimestampDisjointQuery) -> Result<()> {
        self.context.check_timestamp_disjoint_query(query)?;
        let slot = self
            .open_disjoint
            .iter()
            .position(|open| open.same_object(query))
            .ok_or(Error::INVALID_CALL)?;
        self.record(Command::EndTimestampDisjoint(query.clone()))?;
        self.open_disjoint.remove(slot);
        Ok(())
    }

    pub fn set_predication(
        &mut self,
        query: Option<&OcclusionPredicate>,
        value: bool,
    ) -> Result<()> {
        self.context.0.dxgi_device().check_live()?;
        if let Some(query) = query {
            self.context.check_predicate_owner(query)?;
            let open = self
                .open_predicates
                .iter()
                .any(|open| open.same_object(query));
            let issued_here = self.commands.iter().rev().any(|command| {
                matches!(command, Command::EndOcclusion(ended) if ended.same_object(query))
            });
            if open || (!issued_here && !query.is_issued()) {
                return Err(Error::INVALID_CALL);
            }
        }
        self.record_predication(Predication::new(query, value))
    }

    pub fn predication(&self) -> (Option<OcclusionPredicate>, bool) {
        self.context.predication()
    }

    fn record_predication(&mut self, binding: Predication) -> Result<()> {
        self.record(Command::Predication(binding.clone()))?;
        self.context
            .context_state()
            .bindings
            .borrow_mut()
            .predication = binding;
        self.snapshot = None;
        Ok(())
    }

    pub fn clear_state(&mut self) -> Result<()> {
        self.context.0.dxgi_device().check_live()?;
        if self
            .context
            .context_state()
            .bindings
            .borrow()
            .predication
            .query_is_bound()
        {
            self.record_predication(Predication::default())?;
        }
        self.context.clear_state()?;
        self.snapshot = None;
        Ok(())
    }

    pub fn begin_occlusion_predicate(&mut self, predicate: &OcclusionPredicate) -> Result<()> {
        self.context.check_predicate_owner(predicate)?;
        if self
            .context
            .context_state()
            .bindings
            .borrow()
            .predication
            .contains(predicate)
            || self
                .open_predicates
                .iter()
                .any(|open| open.same_object(predicate))
        {
            return Err(Error::INVALID_CALL);
        }
        self.open_predicates
            .try_reserve(1)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        self.predicate_starts
            .try_reserve(1)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        let start = self.commands.len();
        self.record(Command::BeginOcclusion(predicate.clone()))?;
        self.predicate_starts.push(start);
        self.open_predicates.push(predicate.clone());
        Ok(())
    }

    pub fn end_occlusion_predicate(&mut self, predicate: &OcclusionPredicate) -> Result<()> {
        self.context.check_predicate_owner(predicate)?;
        if self
            .context
            .context_state()
            .bindings
            .borrow()
            .predication
            .contains(predicate)
        {
            return Err(Error::INVALID_CALL);
        }
        let slot = self
            .open_predicates
            .iter()
            .position(|open| open.same_object(predicate))
            .ok_or(Error::INVALID_CALL)?;
        self.record(Command::EndOcclusion(predicate.clone()))?;
        self.open_predicates.swap_remove(slot);
        Ok(())
    }

    pub fn begin_occlusion_query(&mut self, query: &OcclusionQuery) -> Result<()> {
        self.context.check_occlusion_query(query)?;
        if self.open_counted.iter().any(|open| open.same_object(query)) {
            return Err(Error::INVALID_CALL);
        }
        self.open_counted
            .try_reserve(1)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        self.counted_starts
            .try_reserve(1)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        let start = self.commands.len();
        self.record(Command::BeginCountedOcclusion(query.clone()))?;
        self.counted_starts.push(start);
        self.open_counted.push(query.clone());
        Ok(())
    }

    pub fn end_occlusion_query(&mut self, query: &OcclusionQuery) -> Result<()> {
        self.context.check_occlusion_query(query)?;
        let slot = self
            .open_counted
            .iter()
            .position(|open| open.same_object(query))
            .ok_or(Error::INVALID_CALL)?;
        self.record(Command::EndCountedOcclusion(query.clone()))?;
        self.open_counted.remove(slot);
        Ok(())
    }

    pub fn begin_stream_output_statistics(
        &mut self,
        query: &StreamOutputStatisticsQuery,
    ) -> Result<()> {
        self.context.check_stream_output_statistics(query)?;
        if self
            .open_stream_statistics
            .iter()
            .any(|open| open.same_object(query))
        {
            return Err(Error::INVALID_CALL);
        }
        self.open_stream_statistics
            .try_reserve(1)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        self.stream_statistics_starts
            .try_reserve(1)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        let start = self.commands.len();
        self.record(Command::BeginStreamOutputStatistics(query.clone()))?;
        self.stream_statistics_starts.push(start);
        self.open_stream_statistics.push(query.clone());
        Ok(())
    }

    pub fn end_stream_output_statistics(
        &mut self,
        query: &StreamOutputStatisticsQuery,
    ) -> Result<()> {
        self.context.check_stream_output_statistics(query)?;
        let slot = self
            .open_stream_statistics
            .iter()
            .position(|open| open.same_object(query))
            .ok_or(Error::INVALID_CALL)?;
        self.record(Command::EndStreamOutputStatistics(query.clone()))?;
        self.open_stream_statistics.remove(slot);
        Ok(())
    }

    pub fn begin_pipeline_statistics(
        &mut self,
        query: &super::PipelineStatisticsQuery,
    ) -> Result<()> {
        self.context.check_pipeline_statistics(query)?;
        if self
            .open_pipeline_statistics
            .iter()
            .any(|open| open.same_object(query))
        {
            return Err(Error::INVALID_CALL);
        }
        self.open_pipeline_statistics
            .try_reserve(1)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        self.pipeline_statistics_starts
            .try_reserve(1)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        let start = self.commands.len();
        self.record(Command::BeginPipelineStatistics(query.clone()))?;
        self.pipeline_statistics_starts.push(start);
        self.open_pipeline_statistics.push(query.clone());
        Ok(())
    }

    pub fn end_pipeline_statistics(
        &mut self,
        query: &super::PipelineStatisticsQuery,
    ) -> Result<()> {
        self.context.check_pipeline_statistics(query)?;
        let slot = self
            .open_pipeline_statistics
            .iter()
            .position(|open| open.same_object(query))
            .ok_or(Error::INVALID_CALL)?;
        self.record(Command::EndPipelineStatistics(query.clone()))?;
        self.open_pipeline_statistics.remove(slot);
        Ok(())
    }

    pub fn set_stream_output_targets(
        &mut self,
        requested: &[Option<super::StreamOutputTarget<'_>>],
    ) -> Result<()> {
        let targets = self.context.0.prepare_stream_output_targets(requested)?;
        self.record(Command::StreamOutputs(targets.clone()))?;
        stream_output::bind_targets(
            &mut self.context.context_state().bindings.borrow_mut(),
            &targets,
        );
        self.snapshot = None;
        Ok(())
    }

    pub fn draw(&mut self, vertex_count: u32, start_vertex: u32) -> Result<()> {
        self.record_draw(draw_range(start_vertex, vertex_count)?, None, 0..1)
    }

    pub fn draw_indexed(
        &mut self,
        index_count: u32,
        start_index: u32,
        base_vertex: i32,
    ) -> Result<()> {
        self.record_draw(
            draw_range(start_index, index_count)?,
            Some(base_vertex),
            0..1,
        )
    }

    pub fn draw_instanced(
        &mut self,
        vertex_count: u32,
        instance_count: u32,
        start_vertex: u32,
        start_instance: u32,
    ) -> Result<()> {
        self.context.0.dxgi_device().check_live()?;
        if self
            .context
            .0
            .feature_level()
            .is_some_and(|level| level <= FeatureLevel::Level9_3)
        {
            return Err(Error::UNSUPPORTED);
        }
        self.record_draw(
            draw_range(start_vertex, vertex_count)?,
            None,
            draw_range(start_instance, instance_count)?,
        )
    }

    pub fn draw_indexed_instanced(
        &mut self,
        index_count: u32,
        instance_count: u32,
        start_index: u32,
        base_vertex: i32,
        start_instance: u32,
    ) -> Result<()> {
        self.context.0.dxgi_device().check_live()?;
        if self
            .context
            .0
            .feature_level()
            .is_some_and(|level| level < FeatureLevel::Level9_3)
        {
            return Err(Error::UNSUPPORTED);
        }
        self.record_draw(
            draw_range(start_index, index_count)?,
            Some(base_vertex),
            draw_range(start_instance, instance_count)?,
        )
    }

    pub fn draw_auto(&mut self) -> Result<()> {
        self.context.0.dxgi_device().check_live()?;
        self.record_work(Work::DrawAuto)
    }

    pub fn draw_instanced_indirect(&mut self, arguments: &Buffer, offset: u32) -> Result<()> {
        self.record_indirect_draw(arguments, offset, false)
    }

    pub fn draw_indexed_instanced_indirect(
        &mut self,
        arguments: &Buffer,
        offset: u32,
    ) -> Result<()> {
        self.record_indirect_draw(arguments, offset, true)
    }

    fn record_indirect_draw(
        &mut self,
        arguments: &Buffer,
        offset: u32,
        indexed: bool,
    ) -> Result<()> {
        self.context.0.dxgi_device().check_live()?;
        arguments.check_indirect(&self.context.0, offset, if indexed { 20 } else { 16 })?;
        self.record_work(Work::DrawIndirect(IndirectWork {
            arguments: arguments.1.clone(),
            offset,
            indexed,
        }))
    }

    pub fn set_output_merger(
        &mut self,
        targets: Option<OutputTargets<'_>>,
        uavs: Option<OutputUavRange<'_>>,
    ) -> Result<()> {
        self.context.bind_output_merger(targets, uavs, |counters| {
            self.commands
                .try_reserve(counters.iter().flatten().count())
                .map_err(|_| Error::OUT_OF_MEMORY)?;
            for (counter, value) in counters.into_iter().flatten() {
                self.commands.push(Command::UavCounter(counter, value));
            }
            Ok(())
        })?;
        self.snapshot = None;
        Ok(())
    }

    pub fn set_compute_unordered_access_view_with_initial_count(
        &mut self,
        slot: u32,
        view: Option<&BufferUnorderedAccessView>,
        initial_count: u32,
    ) -> Result<()> {
        if initial_count != u32::MAX {
            self.commands
                .try_reserve(1)
                .map_err(|_| Error::OUT_OF_MEMORY)?;
        }
        if let Some(counter) =
            self.context
                .bind_compute_unordered_access_view(slot, view, initial_count)?
        {
            self.commands
                .push(Command::UavCounter(counter, initial_count));
        }
        self.snapshot = None;
        Ok(())
    }

    pub fn clear_unordered_access_view_uint(
        &mut self,
        view: &BufferUnorderedAccessView,
        values: [u32; 4],
    ) -> Result<()> {
        self.clear_buffer_uav(view, UavClear::Uint(values))
    }

    pub fn clear_unordered_access_view_float(
        &mut self,
        view: &BufferUnorderedAccessView,
        values: [f32; 4],
    ) -> Result<()> {
        self.clear_buffer_uav(view, UavClear::Float(values))
    }

    pub(super) fn clear_buffer_uav(
        &mut self,
        view: &BufferUnorderedAccessView,
        clear: UavClear,
    ) -> Result<()> {
        self.context.check_clear_uav(view, clear)?;
        self.record_work(Work::ClearBufferUav(view.clone(), clear))
    }

    pub fn clear_texture_unordered_access_view_uint(
        &mut self,
        view: &TextureUnorderedAccessView,
        values: [u32; 4],
    ) -> Result<()> {
        self.clear_texture_uav(view, UavClear::Uint(values))
    }

    pub fn clear_texture_unordered_access_view_float(
        &mut self,
        view: &TextureUnorderedAccessView,
        values: [f32; 4],
    ) -> Result<()> {
        self.clear_texture_uav(view, UavClear::Float(values))
    }

    pub(super) fn clear_texture_uav(
        &mut self,
        view: &TextureUnorderedAccessView,
        clear: UavClear,
    ) -> Result<()> {
        self.context.check_clear_texture_uav(view, clear)?;
        self.record_work(Work::ClearTextureUav(view.clone(), clear))
    }

    pub fn copy_structure_count(
        &mut self,
        destination: &Buffer,
        byte_offset: u32,
        view: &BufferUnorderedAccessView,
    ) -> Result<()> {
        self.context
            .check_structure_count(destination, byte_offset, view)?;
        self.record_work(Work::CopyStructureCount(
            destination.clone(),
            byte_offset,
            view.clone(),
        ))
    }

    pub fn dispatch(&mut self, groups: [u32; 3]) -> Result<()> {
        self.context.0.check_compute()?;
        if groups.into_iter().any(|count| count > 65_535) {
            return Err(Error::INVALID_ARGUMENT);
        }
        if groups.contains(&0) {
            return Ok(());
        }
        self.record_work(Work::Dispatch(groups))
    }

    pub fn dispatch_indirect(&mut self, arguments: &Buffer, byte_offset: u32) -> Result<()> {
        self.context.0.check_compute()?;
        arguments.check_indirect(&self.context.0, byte_offset, 12)?;
        self.record_work(Work::DispatchIndirect(arguments.1.clone(), byte_offset))
    }

    fn record_draw(
        &mut self,
        range: Range<u32>,
        base_vertex: Option<i32>,
        instances: Range<u32>,
    ) -> Result<()> {
        self.context.0.dxgi_device().check_live()?;
        if range.is_empty() || instances.is_empty() {
            return Ok(());
        }
        self.record_work(Work::Draw {
            range,
            base_vertex,
            instances,
        })
    }

    fn record_work(&mut self, work: Work) -> Result<()> {
        let state = self
            .snapshot
            .get_or_insert_with(|| Rc::new(self.context.context_state().bindings.borrow().clone()))
            .clone();
        self.record(Command::Execute(state, work))
    }

    pub fn finish_command_list(&mut self) -> Result<CommandList> {
        self.finish_command_list_with_state(false)
    }

    pub fn finish_command_list_with_state(&mut self, restore_state: bool) -> Result<CommandList> {
        self.context.0.dxgi_device().check_live()?;
        let annotation_depth = self.context.context_state().annotation_depth.get();
        self.commands
            .try_reserve(
                self.open_predicates.len()
                    + self.open_counted.len()
                    + self.open_stream_statistics.len()
                    + self.open_pipeline_statistics.len()
                    + self.open_disjoint.len()
                    + annotation_depth,
            )
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        if !restore_state {
            self.clear_state()?;
        }
        self.commands
            .extend(self.open_predicates.drain(..).map(Command::EndOcclusion));
        self.commands.extend(
            self.open_counted
                .drain(..)
                .map(Command::EndCountedOcclusion),
        );
        self.commands.extend(
            self.open_stream_statistics
                .drain(..)
                .map(Command::EndStreamOutputStatistics),
        );
        self.commands.extend(
            self.open_pipeline_statistics
                .drain(..)
                .map(Command::EndPipelineStatistics),
        );
        self.commands.extend(
            self.open_disjoint
                .drain(..)
                .map(Command::EndTimestampDisjoint),
        );
        self.commands
            .extend((0..annotation_depth).map(|_| Command::Annotation(CommandAnnotation::End)));
        self.context.context_state().annotation_depth.set(0);
        self.discarded_transfers.clear();
        Ok(CommandList(Rc::new(Recording {
            device: self.context.device(),
            level: self.context.execution_feature_level(),
            commands: std::mem::take(&mut self.commands),
            predicate_starts: std::mem::take(&mut self.predicate_starts),
            counted_starts: std::mem::take(&mut self.counted_starts),
            stream_statistics_starts: std::mem::take(&mut self.stream_statistics_starts),
            pipeline_statistics_starts: std::mem::take(&mut self.pipeline_statistics_starts),
            disjoint_starts: std::mem::take(&mut self.disjoint_starts),
        })))
    }

    pub(super) fn input_topology(&self) -> Option<InputTopology> {
        self.context.input_topology()
    }

    pub fn topology(&self) -> Option<Assembly> {
        self.context.topology()
    }

    pub fn adjacency_topology(&self) -> Option<Adjacency> {
        self.context.adjacency_topology()
    }

    pub fn patch_topology(&self) -> Option<u8> {
        self.context.patch_topology()
    }

    pub fn hull_shader(&self) -> Option<HullShader> {
        self.context.hull_shader()
    }
    pub fn domain_shader(&self) -> Option<DomainShader> {
        self.context.domain_shader()
    }
}

macro_rules! deferred_bindings {
    ($(fn $name:ident($($argument:ident: $ty:ty),*);)+) => {
        impl DeferredContext {
            $(pub fn $name(&mut self, $($argument: $ty),*) -> Result<()> {
                self.context.$name($($argument),*)?;
                self.snapshot = None;
                Ok(())
            })+
        }
    }
}

deferred_bindings! {
    fn set_render_target(target: Option<&RenderTargetView>);
    fn set_render_targets(target: Option<&RenderTargetView>, depth: Option<&DepthStencilView>);
    fn set_render_target_slots(targets: &[Option<&RenderTargetView>], depth: Option<&DepthStencilView>);
    fn set_vertex_buffer(slot: u32, buffer: Option<&Buffer>, stride: u32, offset: u32);
    fn set_index_buffer(buffer: Option<&Buffer>, format: IndexWidth, offset: u32);
    fn set_constant_buffer(stage: ShaderStage, slot: u32, buffer: Option<&Buffer>);
    fn set_constant_buffer_range(stage: super::ConstantStage, slot: u32, buffer: Option<&Buffer>, range: Option<[u32; 2]>);
    fn set_viewport(viewport: Option<Viewport>);
    fn set_viewports(viewports: &[Viewport]);
    fn set_topology(topology: Option<Assembly>);
    fn set_adjacency_topology(topology: Option<Adjacency>);
    fn set_patch_topology(control_points: Option<u8>);
    fn set_cull_mode(cull: Cull);
    fn set_vertex_shader(shader: Option<&VertexShader>);
    fn set_vertex_shader_classes(shader: Option<&VertexShader>, instances: &[ClassInstance]);
    fn set_pixel_shader(shader: Option<&PixelShader>);
    fn set_pixel_shader_classes(shader: Option<&PixelShader>, instances: &[ClassInstance]);
    fn set_geometry_shader(shader: Option<&GeometryShader>);
    fn set_geometry_shader_classes(shader: Option<&GeometryShader>, instances: &[ClassInstance]);
    fn set_geometry_constant_buffer(slot: u32, buffer: Option<&Buffer>);
    fn set_hull_shader(shader: Option<&HullShader>);
    fn set_hull_shader_classes(shader: Option<&HullShader>, instances: &[ClassInstance]);
    fn set_domain_shader(shader: Option<&DomainShader>);
    fn set_domain_shader_classes(shader: Option<&DomainShader>, instances: &[ClassInstance]);
    fn set_hull_constant_buffer(slot: u32, buffer: Option<&Buffer>);
    fn set_domain_constant_buffer(slot: u32, buffer: Option<&Buffer>);
    fn set_input_layout(layout: Option<&InputLayout>);
    fn set_shader_resource(stage: ShaderStage, slot: u32, resource: Option<&ShaderResourceView>);
    fn set_sampler(stage: ShaderStage, slot: u32, sampler: Option<&SamplerState>);
    fn set_stage_shader_resource(stage: ResourceStage, slot: u32, resource: Option<&ShaderResourceView>);
    fn set_stage_buffer_resource(stage: ResourceStage, slot: u32, resource: Option<&BufferShaderResourceView>);
    fn set_stage_sampler(stage: ResourceStage, slot: u32, sampler: Option<&SamplerState>);
    fn set_depth_stencil_state(state: Option<&DepthStencilState>, stencil_reference: u32);
    fn set_blend_state(state: Option<&BlendState>, blend_factor: Option<[f32; 4]>, sample_mask: u32);
    fn set_rasterizer_state(state: Option<&RasterizerState>);
    fn set_scissor_rect(scissor: Option<SignedRect>);
    fn set_scissor_rects(scissors: &[SignedRect]);
    fn set_compute_shader(shader: Option<&ComputeShader>);
    fn set_compute_shader_classes(shader: Option<&ComputeShader>, instances: &[ClassInstance]);
    fn set_compute_constant_buffer(slot: u32, buffer: Option<&Buffer>);
    fn set_compute_shader_resource(slot: u32, view: Option<&BufferShaderResourceView>);
    fn set_compute_texture_unordered_access_view(slot: u32, view: Option<&super::TextureUnorderedAccessView>);
    fn set_compute_texture_resource(slot: u32, view: Option<&ShaderResourceView>);
    fn set_compute_sampler(slot: u32, sampler: Option<&SamplerState>);
    fn set_compute_unordered_access_view(slot: u32, view: Option<&BufferUnorderedAccessView>);
}

impl Recording {
    fn disjoint_queries(&self) -> impl Iterator<Item = &TimestampDisjointQuery> {
        self.disjoint_starts.iter().map(|&start| {
            let Command::BeginTimestampDisjoint(query) = &self.commands[start] else {
                unreachable!()
            };
            query
        })
    }

    fn counted_queries(&self) -> impl Iterator<Item = &OcclusionQuery> {
        self.counted_starts.iter().map(|&start| {
            let Command::BeginCountedOcclusion(query) = &self.commands[start] else {
                unreachable!()
            };
            query
        })
    }

    fn stream_statistics(&self) -> impl Iterator<Item = &StreamOutputStatisticsQuery> {
        self.stream_statistics_starts.iter().map(|&start| {
            let Command::BeginStreamOutputStatistics(query) = &self.commands[start] else {
                unreachable!()
            };
            query
        })
    }

    fn predicates(&self) -> impl Iterator<Item = &OcclusionPredicate> {
        self.predicate_starts.iter().map(|&start| {
            let Command::BeginOcclusion(predicate) = &self.commands[start] else {
                unreachable!()
            };
            predicate
        })
    }

    fn pipeline_statistics(&self) -> impl Iterator<Item = &super::PipelineStatisticsQuery> {
        self.pipeline_statistics_starts.iter().map(|&start| {
            let Command::BeginPipelineStatistics(query) = &self.commands[start] else {
                unreachable!()
            };
            query
        })
    }
}

impl CommandList {
    pub(super) fn weak_native(&self) -> super::WeakNative {
        super::weak_native(&self.0)
    }

    pub fn device(&self) -> Device {
        self.0.device.clone()
    }

    pub fn same_object(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

impl ImmediateContext {
    pub fn execute_command_list(
        &self,
        renderer: &mut impl Renderer,
        commands: &CommandList,
    ) -> Result<()> {
        self.execute_command_list_with_state(renderer, commands, true)
    }

    pub fn execute_command_list_with_state(
        &self,
        renderer: &mut impl Renderer,
        commands: &CommandList,
        restore_state: bool,
    ) -> Result<()> {
        let mut replay = Replay::new(self, renderer, commands, restore_state)?;
        replay.advance(renderer, false)?;
        Ok(())
    }

    pub async fn execute_command_list_with_readback(
        &self,
        renderer: &mut impl Renderer,
        commands: &CommandList,
        restore_state: bool,
    ) -> Result<()> {
        let mut replay = Replay::new(self, renderer, commands, restore_state)?;
        while let Some(work) = replay.advance(renderer, true)? {
            let arguments = Buffer(self.0.clone(), work.arguments.clone());
            self.submit_indirect_draw_with_readback(
                renderer,
                &arguments,
                work.offset,
                work.indexed,
            )
            .await?;
        }
        Ok(())
    }
}

struct Replay<'a> {
    context: &'a ImmediateContext,
    recording: &'a Recording,
    commands: std::slice::Iter<'a, Command>,
    previous_state: Option<&'a Rc<Bindings>>,
    previous: Bindings,
    previous_level: Option<Option<FeatureLevel>>,
    restore_state: bool,
    completed: bool,
}

impl<'a> Replay<'a> {
    fn new(
        context: &'a ImmediateContext,
        renderer: &impl Renderer,
        commands: &'a CommandList,
        restore_state: bool,
    ) -> Result<Self> {
        context.0.dxgi_device().check_renderer(renderer)?;
        if !context.0.same_object(&commands.0.device) {
            return Err(Error::INVALID_ARGUMENT);
        }
        let recording = &commands.0;
        if recording.predicates().any(OcclusionPredicate::is_active)
            || recording.counted_queries().any(OcclusionQuery::is_active)
            || recording
                .stream_statistics()
                .any(StreamOutputStatisticsQuery::is_active)
            || recording
                .pipeline_statistics()
                .any(super::PipelineStatisticsQuery::is_active)
            || recording
                .disjoint_queries()
                .any(TimestampDisjointQuery::is_active)
        {
            return Err(Error::INVALID_CALL);
        }
        let previous = std::mem::take(&mut *context.context_state().bindings.borrow_mut());
        let previous_level = context
            .context_state()
            .replay_level
            .replace(Some(recording.level));
        Ok(Self {
            context,
            recording,
            commands: recording.commands.iter(),
            previous_state: None,
            previous,
            previous_level,
            restore_state,
            completed: false,
        })
    }

    fn advance(
        &mut self,
        renderer: &mut impl Renderer,
        suspend_at_indirect: bool,
    ) -> Result<Option<&'a IndirectWork>> {
        let context = self.context;
        for command in self.commands.by_ref() {
            match command {
                Command::Annotation(annotation) => renderer
                    .annotate_commands(annotation)
                    .map_err(|error| context.0.render_error(error))?,
                Command::Tiles(command) => context.execute_tile_command(renderer, command)?,
                Command::StreamOutputs(targets) => stream_output::reset_offsets(targets),
                Command::UavCounter(memory, value) => {
                    memory.replace_cpu_contents(Rc::from(value.to_le_bytes()))
                }
                Command::ResourceMinLod(texture, lod) => {
                    if self.context.apply_resource_min_lod(texture, *lod)? {
                        self.previous.discard_prepared();
                    }
                }
                Command::Predication(binding) => {
                    if !binding.valid() {
                        return Err(Error::INVALID_CALL);
                    }
                    context.context_state().bindings.borrow_mut().predication = binding.clone();
                }
                Command::Event(event) => context.end_event(renderer, event)?,
                Command::Timestamp(query) => context.end_timestamp(renderer, query)?,
                Command::BeginTimestampDisjoint(query) => {
                    context.begin_timestamp_disjoint(renderer, query)?
                }
                Command::EndTimestampDisjoint(query) => {
                    context.end_timestamp_disjoint(renderer, query)?
                }
                Command::BeginOcclusion(predicate) => {
                    context.begin_occlusion_predicate(predicate)?
                }
                Command::EndOcclusion(predicate) => {
                    context.end_occlusion_predicate(renderer, predicate)?
                }
                Command::BeginCountedOcclusion(query) => context.begin_occlusion_query(query)?,
                Command::EndCountedOcclusion(query) => {
                    context.end_occlusion_query(renderer, query)?
                }
                Command::BeginStreamOutputStatistics(query) => {
                    context.begin_stream_output_statistics(query)?
                }
                Command::EndStreamOutputStatistics(query) => {
                    context.end_stream_output_statistics(renderer, query)?
                }
                Command::BeginPipelineStatistics(query) => {
                    context.begin_pipeline_statistics(query)?
                }
                Command::EndPipelineStatistics(query) => {
                    context.end_pipeline_statistics(renderer, query)?
                }
                Command::Execute(state, work) => {
                    if self
                        .previous_state
                        .is_none_or(|previous| !Rc::ptr_eq(previous, state))
                    {
                        *context.context_state().bindings.borrow_mut() = state.as_ref().clone();
                        self.previous_state = Some(state);
                    }
                    match work {
                        Work::Transfer(transfer) => transfer.execute(context, renderer)?,
                        Work::ClearBufferUav(view, values) => {
                            context.clear_buffer_uav(renderer, view, *values)?
                        }
                        Work::ClearTextureUav(view, values) => {
                            context.clear_texture_uav(renderer, view, *values)?
                        }
                        Work::CopyStructureCount(destination, offset, view) => {
                            context.copy_structure_count(renderer, destination, *offset, view)?
                        }
                        Work::Clear(view, color) => {
                            context.clear_view(renderer, view, *color, &[])?
                        }
                        Work::UpdateBuffer(buffer, data) => {
                            context.apply_update_with_renderer(renderer, buffer, data.clone())?
                        }
                        Work::UpdateTexture(update) => update.execute(context, renderer)?,
                        Work::Draw {
                            range,
                            base_vertex,
                            instances,
                        } => {
                            context.submit_draw(
                                renderer,
                                range.clone(),
                                *base_vertex,
                                instances.clone(),
                            )?;
                        }
                        Work::DrawAuto => context.draw_auto(renderer)?,
                        Work::DrawIndirect(work) => {
                            if suspend_at_indirect {
                                return Ok(Some(work));
                            }
                            let arguments = Buffer(context.0.clone(), work.arguments.clone());
                            if work.indexed {
                                context.draw_indexed_instanced_indirect(
                                    renderer,
                                    &arguments,
                                    work.offset,
                                )?;
                            } else {
                                context.draw_instanced_indirect(
                                    renderer,
                                    &arguments,
                                    work.offset,
                                )?;
                            }
                        }
                        Work::Dispatch(groups) => context.dispatch(renderer, *groups)?,
                        Work::DispatchIndirect(buffer, offset) => {
                            let arguments = Buffer(context.0.clone(), buffer.clone());
                            context.dispatch_indirect(renderer, &arguments, *offset)?;
                        }
                    }
                }
            }
        }
        self.completed = true;
        Ok(None)
    }
}

impl Drop for Replay<'_> {
    fn drop(&mut self) {
        self.context
            .context_state()
            .replay_level
            .set(self.previous_level);
        if !self.completed {
            for query in self.recording.disjoint_queries() {
                query.abandon();
            }
            for predicate in self.recording.predicates() {
                self.context.abandon_occlusion_predicate(predicate);
            }
            for query in self.recording.counted_queries() {
                self.context.abandon_occlusion_query(query);
            }
            for query in self.recording.stream_statistics() {
                self.context.abandon_stream_output_statistics(query);
            }
            for query in self.recording.pipeline_statistics() {
                self.context.abandon_pipeline_statistics(query);
            }
        }
        let mut previous = if self.restore_state {
            std::mem::take(&mut self.previous)
        } else {
            Bindings::default()
        };
        previous.discard_prepared();
        *self.context.context_state().bindings.borrow_mut() = previous;
    }
}

#[cfg(test)]
mod tests;
