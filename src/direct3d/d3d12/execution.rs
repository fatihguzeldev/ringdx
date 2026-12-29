use super::{
    CommandList, Device, Error, IndirectOperation, QueueType, ResourceState as S, Result,
    commands::{Command, Stream},
    compute::ComputeBindings,
    draw::{Binding, Graphics, IndirectDraw, TableSnapshot},
    state::GroupStates,
};
use crate::graphics::{
    BlitCompletion, Clear, DeviceLoss, DeviceLossReason, Renderer,
    modern::{BufferMemory, DispatchGroups, TextureMutation},
};
use std::rc::Rc;

pub(super) struct Group {
    streams: Vec<Rc<Stream>>,
    live_inputs: Vec<super::Buffer>,
    roots: Vec<super::root::Resolved>,
    tables: Vec<ComputeBindings>,
    graphics_tables: Vec<TableSnapshot>,
    kind: QueueType,
    lane: u64,
    loss: DeviceLoss,
    pub(super) tile_leases: Vec<crate::graphics::tiled::TileBindings>,
}

impl Group {
    pub(super) fn accept(
        device: &Device,
        kind: QueueType,
        lane: u64,
        lists: &[&CommandList],
    ) -> Result<Self> {
        device.check_live()?;
        if kind == QueueType::Bundle {
            return Err(Error::INVALID_ARGUMENT);
        }
        let mut streams = Vec::<Rc<Stream>>::new();
        streams
            .try_reserve_exact(lists.len())
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        let mut pass_history = Default::default();
        for list in lists {
            let stream = list.stream(device.dxgi_device(), kind)?;
            if !stream
                .edges
                .follows(streams.last().map(|s| &s.edges), &mut pass_history)
            {
                return Err(Error::INVALID_ARGUMENT);
            }
            streams.push(stream);
        }
        if streams.last().is_some_and(|s| s.edges.suspended()) {
            return Err(Error::INVALID_ARGUMENT);
        }
        let mut tables = Vec::new();
        let mut graphics_tables = Vec::new();
        let mut shared = Default::default();
        let mut live_inputs = None;
        let mut roots = Vec::new();
        let mut capture = |command: &Command| -> Result<()> {
            if let Command::Indirect(cmd) = command
                && (!cmd.inputs.is_empty() || cmd.roots.is_some())
                && cmd.max != 0
            {
                live_inputs.get_or_insert_with(|| device.owner().addresses().live_inputs());
            }
            let command = if let Command::Indirect(cmd) = command
                && let Some(pending) = &cmd.roots
            {
                roots.push(pending.resolve(live_inputs.as_deref().unwrap_or_default())?);
                &roots.last().unwrap().binding
            } else {
                command
            };
            if let Command::Graphics(Binding::Table(table)) = command {
                graphics_tables
                    .try_reserve(1)
                    .map_err(|_| Error::OUT_OF_MEMORY)?;
                graphics_tables.push(table.capture(device, &mut shared)?);
            } else if let Command::Compute(table) = command {
                tables.try_reserve(1).map_err(|_| Error::OUT_OF_MEMORY)?;
                tables.push(table.capture(device, &mut shared)?);
            }
            Ok(())
        };
        for stream in &streams {
            for command in &stream.commands {
                if let Command::Bundle(bundle) = command {
                    if !bundle.current() {
                        return Err(Error::INVALID_ARGUMENT);
                    }
                    for nested in &bundle.commands {
                        capture(nested)?;
                    }
                } else {
                    capture(command)?;
                }
            }
        }
        Ok(Self {
            streams,
            live_inputs: live_inputs.unwrap_or_default(),
            roots,
            tables,
            graphics_tables,
            kind,
            lane,
            loss: device.dxgi_device().loss().clone(),
            tile_leases: Vec::new(),
        })
    }

    #[cfg(test)]
    fn execute(&self, renderer: &mut impl Renderer) -> Result<()> {
        self.execute_observed(renderer, |_| {}).map(drop)
    }

    pub(super) fn execute_observed(
        &self,
        renderer: &mut impl Renderer,
        mut deliver: impl FnMut(BlitCompletion),
    ) -> Result<(
        Vec<crate::graphics::tiled::TileBindings>,
        super::fence::barrier::Pending,
    )> {
        let mut states = GroupStates::new(self.kind);
        let mut pending = super::queries::Pending::default();
        let mut tables = Vec::<super::indirect::AddressTable>::new();
        let mut projections = Vec::new();
        self.visit(|command, bindings| {
            if let Command::Indirect(cmd) = command {
                let limit = renderer.addressed_indirect_limit();
                let roots = if let Some(root) = bindings.resolved {
                    let roots = cmd.prepare_roots(root, &self.live_inputs, &mut states, limit)?;
                    projections.push(roots);
                    projections.last().unwrap().as_slice()
                } else {
                    &[]
                };
                if !cmd.inputs.is_empty() || cmd.draw_fields().is_some() {
                    tables.push(cmd.prepare_inputs(
                        &self.live_inputs,
                        &mut states,
                        limit,
                        roots,
                    )?);
                }
            }
            command.validate(&mut states, self.lane, bindings, renderer, &mut pending)
        })?;
        let leases = states.tile_leases()?;
        states.uploads.capture()?;
        let mut inputs = tables.into_iter();
        let mut projections = projections.into_iter();
        if let Err(error) = self.visit(|command, bindings| {
            if let Command::Indirect(cmd) = command {
                if bindings.resolved.is_some() {
                    let roots = projections.next().unwrap();
                    if cmd.operation == IndirectOperation::DispatchMesh {
                        return bindings.graphics.indirect_mesh(
                            renderer,
                            cmd,
                            bindings.queries.for_mesh(),
                            &roots,
                        );
                    }
                    if cmd.draw_fields().is_some() {
                        return cmd.draw_inputs(
                            renderer,
                            &bindings.graphics,
                            &bindings.queries,
                            inputs.next().unwrap(),
                            &roots,
                        );
                    }
                    if let Some(layout) = bindings.resolved.and_then(|r| r.stream.as_ref()) {
                        return cmd.dispatch_roots(
                            renderer,
                            &roots,
                            bindings.compute()?,
                            layout,
                            &bindings.queries,
                        );
                    }
                    for i in 0..cmd.max {
                        let record = cmd.record_at(i);
                        cmd.transfer_roots(renderer, &roots, i, false)?;
                        if !cmd.inputs.is_empty() {
                            record.draw_inputs(
                                renderer,
                                &bindings.graphics,
                                &bindings.queries,
                                inputs.next().unwrap(),
                                &[],
                            )?;
                        } else {
                            Command::Indirect(record.clone()).encode(
                                renderer,
                                bindings,
                                &mut deliver,
                            )?;
                        }
                        cmd.transfer_roots(renderer, &roots, i, true)?;
                    }
                    if cmd.max == 0 && !cmd.inputs.is_empty() {
                        inputs.next();
                    }
                    return Ok(());
                }
                if !cmd.inputs.is_empty() {
                    return cmd.draw_inputs(
                        renderer,
                        &bindings.graphics,
                        &bindings.queries,
                        inputs.next().unwrap(),
                        &[],
                    );
                }
            }
            command.encode(renderer, bindings, &mut deliver)
        }) {
            // The renderer can have already submitted a prefix. Never replay or expose that
            // prefix under the previous group's state.
            let reason = if error == Error::DEVICE_REMOVED {
                DeviceLossReason::Removed
            } else {
                DeviceLossReason::DriverInternal
            };
            self.loss.report_reason(reason);
            return Err(Error::DEVICE_REMOVED);
        }
        if self.loss.is_lost() {
            return Err(Error::DEVICE_REMOVED);
        }
        let fences = std::mem::take(&mut states.fences);
        states.publish(self.kind);
        Ok((leases, fences))
    }

    fn visit<'a>(
        &'a self,
        mut operation: impl FnMut(&'a Command, &mut Bindings<'a>) -> Result<()>,
    ) -> Result<()> {
        let mut tables = self.tables.iter();
        let mut graphics_tables = self.graphics_tables.iter();
        let mut roots = self.roots.iter();
        for stream in &self.streams {
            let mut bindings = Bindings::default();
            for command in &stream.commands {
                match command {
                    Command::ClearState => {
                        // Active BeginQuery/EndQuery pairs survive a binding reset.
                        bindings.compute = None;
                        bindings.graphics = Graphics::cleared();
                        bindings.queries.predicate = None;
                        bindings.predicated = false;
                    }
                    Command::Indirect(cmd) if cmd.roots.is_some() => {
                        let resolved = roots.next().unwrap();
                        if let Command::Compute(_) = &resolved.binding {
                            bindings.compute = tables.next();
                            bindings.graphics.pipeline = None;
                        } else {
                            bindings.apply(
                                &resolved.binding,
                                &mut graphics_tables,
                                &mut operation,
                            )?;
                        }
                        bindings.resolved = Some(resolved);
                        bindings.apply(command, &mut graphics_tables, &mut operation)?;
                        bindings.resolved = None;
                    }
                    Command::Compute(_) => {
                        bindings.compute = tables.next();
                        bindings.graphics.pipeline = None;
                    }
                    Command::Bundle(bundle) => {
                        // The parent supplies attachments and IA bindings. The bundle starts
                        // with its own PSO and its final state persists in the parent.
                        bindings.compute = None;
                        bindings.graphics.pipeline = None;
                        for nested in &bundle.commands {
                            bindings.apply(nested, &mut graphics_tables, &mut operation)?;
                        }
                    }
                    command => bindings.apply(command, &mut graphics_tables, &mut operation)?,
                }
            }
        }
        Ok(())
    }
}

#[derive(Default)]
struct Bindings<'a> {
    compute: Option<&'a ComputeBindings>,
    resolved: Option<&'a super::root::Resolved>,
    graphics: Graphics<'a>,
    queries: super::queries::Active,
    predicated: bool,
}

impl<'a> Bindings<'a> {
    fn apply(
        &mut self,
        command: &'a Command,
        graphics_tables: &mut std::slice::Iter<'a, TableSnapshot>,
        operation: &mut impl FnMut(&'a Command, &mut Self) -> Result<()>,
    ) -> Result<()> {
        if let Command::Graphics(binding) = command {
            if matches!(binding, Binding::Pipeline(_) | Binding::Table(_)) {
                self.compute = None;
            }
            self.graphics.bind(binding, graphics_tables);
            Ok(())
        } else {
            // Preflight must account for both outcomes before the renderer
            // snapshots the actual predicate during encoding.
            if let Command::Query(super::queries::Operation::Predication(value)) = command {
                self.predicated = value.is_some();
            }
            if let Command::Indirect(cmd) = command
                && !cmd.inputs.is_empty()
            {
                self.graphics.indirect_inputs = &cmd.inputs;
                operation(command, self)?;
                self.graphics.reset_indirect_inputs();
                return Ok(());
            }
            operation(command, self)
        }
    }

    fn compute(&self) -> Result<&'a ComputeBindings> {
        self.compute.ok_or(Error::INVALID_ARGUMENT)
    }
}

impl Command {
    fn validate<'a>(
        &'a self,
        states: &mut GroupStates<'a>,
        lane: u64,
        bindings: &Bindings<'a>,
        renderer: &impl Renderer,
        pending: &mut super::queries::Pending,
    ) -> Result<()> {
        match self {
            Self::ClearState | Self::Bundle(_) | Self::Compute(_) | Self::Graphics(_) => {
                unreachable!()
            }
            Self::Query(operation) => operation.validate(renderer, states, pending),
            Self::Indirect(cmd) => {
                cmd.validate(states)?;
                if cmd.operation == IndirectOperation::DispatchMesh {
                    pending.validate_mesh(renderer)?;
                } else if pending.open != 0 && cmd.counted().is_some_and(|span| span.records > 1) {
                    return Err(Error::UNSUPPORTED);
                }
                match cmd.operation {
                    IndirectOperation::DispatchMesh => bindings.graphics.validate_indirect_mesh(
                        states,
                        renderer,
                        cmd,
                        bindings.predicated,
                    ),
                    IndirectOperation::Dispatch => {
                        let compute = bindings.compute()?;
                        if let Some(layout) = bindings.resolved.and_then(|r| r.stream.as_ref()) {
                            let implicit = BufferMemory::zeroed(4);
                            compute.check_counted(
                                cmd.counted().unwrap_or_else(|| cmd.span(&implicit, 0)),
                                Some(layout),
                            )?;
                        } else if let Some(span) = cmd.counted().filter(|s| s.records > 1) {
                            compute.check_counted(span, None)?;
                        }
                        compute.validate(states)
                    }
                    IndirectOperation::Draw | IndirectOperation::DrawIndexed => {
                        bindings.graphics.validate(
                            states,
                            cmd.operation == IndirectOperation::DrawIndexed,
                            false,
                            bindings.predicated,
                        )
                    }
                }
            }
            Self::Draw(args) => bindings.graphics.validate(
                states,
                args.indexed,
                args.is_empty(),
                bindings.predicated,
            ),
            Self::DispatchMesh(groups) => {
                pending.validate_mesh(renderer)?;
                bindings
                    .graphics
                    .validate_mesh(states, renderer, *groups, bindings.predicated)
            }
            Self::Video(input, output, op) => {
                op.validate(renderer.video_support())?;
                states.access(&input.tracking, S::VIDEO_PROCESS_READ)?;
                states.access(&output.tracking, S::VIDEO_PROCESS_WRITE)
            }
            Self::Dispatch(_) => bindings.compute()?.validate(states),
            Self::Transcode(request) => request.preflight(renderer, states),
            Self::FeedbackCopy(dst, src) => {
                for state in src.states() {
                    states.access(state, S::COPY_SOURCE)?;
                }
                for state in dst.states() {
                    states.access(state, S::COPY_DEST)?;
                }
                Ok(())
            }
            Self::TextureFill(fill) => fill.validate(
                states,
                renderer,
                bindings.graphics.positions,
                bindings.predicated,
            ),
            Self::Fill(fill) => fill.validate(states, renderer),
            Self::Bound(clear) => {
                clear.validate(&bindings.graphics, states, renderer, bindings.predicated)
            }
            Self::ClearUav(clear) => clear.validate(states),
            Self::UavBarrier(Some(buffer)) => states.access_buffer(buffer, S::UNORDERED_ACCESS),
            Self::UavBarrier(None) => Ok(()),
            Self::Alias(before, after) => states.transfer(
                before.as_ref().map(|r| r.tracking()),
                after.as_ref().map(|r| r.tracking()),
            ),
            Self::Access(resource, required, discard) => {
                states.access_pass(resource.tracking(), *required)?;
                if *discard && let super::commands::Resource::Color(image) = resource {
                    states.discard_depth(image)?;
                }
                Ok(())
            }
            Self::Enhanced(batch) => batch.validate(states, bindings.graphics.positions, lane),
            Self::Barrier(resource, before, after, transition) => {
                if let super::commands::Resource::Color(color) = resource {
                    states.check_depth(color, bindings.graphics.positions)?;
                }
                states.transition(resource.tracking(), *before, *after, *transition, lane)
            }
            Self::ClearBufferTarget(target, ..) => target.validate(states),
            Self::Clear(target, ..) => states.access(&target.tracking, S::RENDER_TARGET),
            Self::ClearDepth(target, depth, stencil, rects) => {
                if depth.is_some() {
                    states.access(&target.tracking, S::DEPTH_WRITE)?;
                }
                if stencil.is_some() {
                    states.access(
                        target.tracking_for(crate::graphics::modern::TextureAspect::Stencil),
                        S::DEPTH_WRITE,
                    )?;
                }
                if depth.is_some()
                    && (rects.is_empty()
                        || rects.iter().any(|r| r.left < r.right && r.top < r.bottom))
                {
                    states.set_depth(target, bindings.graphics.positions, bindings.predicated)?;
                }
                Ok(())
            }
            Self::ResolveRegion(op) => op.preflight(
                renderer,
                states,
                bindings.graphics.positions,
                bindings.predicated,
            ),
            Self::TextureCopy(copy) => copy.preflight(
                renderer,
                states,
                bindings.graphics.positions,
                bindings.predicated,
            ),
            Self::CopyTiles(copy) => copy.preflight(states),
            Self::Copy {
                source,
                source_offset,
                destination,
                size,
                ..
            } => {
                if source.same_object(destination) {
                    return states.copy_in_place(source.tracking());
                }
                states.access_buffer_range(
                    source,
                    S::COPY_SOURCE,
                    *source_offset..source_offset + size,
                )?;
                states.access_buffer(destination, S::COPY_DEST)
            }
        }
    }

    fn encode(
        &self,
        renderer: &mut impl Renderer,
        bindings: &mut Bindings,
        deliver: &mut impl FnMut(BlitCompletion),
    ) -> Result<()> {
        match self {
            Self::ClearState | Self::Bundle(_) | Self::Compute(_) | Self::Graphics(_) => {
                unreachable!()
            }
            Self::Query(operation) => operation.encode(renderer, &mut bindings.queries, deliver)?,
            // Each WebGPU dispatch is a separate storage usage scope.
            // Discard invalidates defined contents. The physical allocation can
            // retain its bytes, including untouched rectangles and aliased data.
            Self::Enhanced(_)
            | Self::Barrier(..)
            | Self::UavBarrier(_)
            | Self::Alias(..)
            | Self::Access(..) => {}
            Self::Indirect(cmd) => match cmd.operation {
                IndirectOperation::DispatchMesh => bindings.graphics.indirect_mesh(
                    renderer,
                    cmd,
                    bindings.queries.for_mesh(),
                    &[],
                )?,
                IndirectOperation::Dispatch => {
                    let compute = bindings.compute()?;
                    if let Some(span) = cmd.counted().filter(|s| s.records > 1) {
                        compute.dispatch_stream(renderer, span, None, &bindings.queries)?;
                    } else {
                        cmd.encode(renderer, |renderer, buffer, offset| {
                            compute.dispatch(
                                renderer,
                                DispatchGroups::Indirect { buffer, offset },
                                &bindings.queries,
                            )
                        })?;
                    }
                }
                IndirectOperation::Draw | IndirectOperation::DrawIndexed => {
                    let indexed = cmd.operation == IndirectOperation::DrawIndexed;
                    if let Some(span) = cmd.counted().filter(|s| s.records > 1) {
                        bindings.graphics.indirect(
                            renderer,
                            indexed,
                            IndirectDraw::Stream(span),
                            &bindings.queries,
                        )?;
                    } else {
                        cmd.encode(renderer, |renderer, buffer, offset| {
                            bindings.graphics.indirect(
                                renderer,
                                indexed,
                                IndirectDraw::Packet(buffer, offset),
                                &bindings.queries,
                            )
                        })?;
                    }
                }
            },
            Self::Draw(args) => {
                bindings
                    .graphics
                    .encode(renderer, args, None, &bindings.queries)?
            }
            Self::DispatchMesh(groups) => {
                bindings
                    .graphics
                    .mesh(renderer, *groups, bindings.queries.for_mesh())?
            }
            Self::Video(_, _, op) => renderer.process_video(op)?,
            Self::Dispatch(groups) => bindings.compute()?.dispatch(
                renderer,
                DispatchGroups::Direct(*groups),
                &bindings.queries,
            )?,
            Self::Transcode(request) => {
                request.encode(renderer, bindings.queries.predicate.as_ref(), deliver)?
            }
            Self::FeedbackCopy(dst, src) => {
                let size = src.memory().size();
                if let Some(test) = bindings.queries.predicate.as_ref() {
                    renderer.copy_modern_buffer_predicated(
                        src.memory(),
                        0,
                        dst.memory(),
                        0,
                        size,
                        test,
                    )?;
                } else {
                    renderer.copy_modern_buffer(src.memory(), 0, dst.memory(), 0, size)?;
                }
            }
            Self::TextureFill(fill) => {
                fill.encode(renderer, bindings.queries.predicate.as_ref())?
            }
            Self::Fill(fill) => {
                fill.encode(renderer, bindings.queries.predicate.as_ref(), deliver)?
            }
            Self::Bound(clear) => clear.encode(
                &bindings.graphics,
                renderer,
                bindings.queries.predicate.as_ref(),
            )?,
            Self::ClearUav(clear) => clear.encode(renderer, bindings.queries.predicate.as_ref())?,
            Self::ClearDepth(target, depth, stencil, rects) => {
                if let Some(test) = &bindings.queries.predicate {
                    renderer.mutate_texture_predicated(
                        TextureMutation::ClearDepthStencil(&target.image, *depth, *stencil, rects),
                        test,
                    )?;
                } else {
                    renderer.clear_depth_stencil_rects(&target.image, *depth, *stencil, rects)?;
                }
            }
            Self::CopyTiles(copy) => {
                copy.encode(renderer, bindings.queries.predicate.as_ref(), deliver)?
            }
            Self::TextureCopy(copy) => {
                copy.encode(renderer, bindings.queries.predicate.as_ref(), deliver)?
            }
            Self::ResolveRegion(op) => op.encode(renderer, bindings.queries.predicate.as_ref())?,
            Self::ClearBufferTarget(target, color, rects) => {
                target.clear(renderer, *color, rects, bindings.queries.predicate.as_ref())?
            }
            Self::Clear(_, image, color, rects) => {
                if let Some(test) = &bindings.queries.predicate {
                    renderer.mutate_texture_predicated(
                        TextureMutation::ClearColor(image, *color, rects),
                        test,
                    )?;
                } else {
                    renderer.clear(Clear {
                        target: image,
                        depth: None,
                        rects,
                        color: Some(*color),
                        z: None,
                        stencil: None,
                    })?;
                }
            }
            Self::Copy {
                source,
                source_offset,
                destination,
                destination_offset,
                size,
            } => {
                let src = source.memory();
                let dst = destination.memory();
                if *size != 0 {
                    let temporary;
                    let (src, offset) = if src.id() == dst.id() {
                        // WebGPU forbids copying between two ranges of one buffer.
                        temporary = BufferMemory::zeroed(*size);
                        renderer.copy_modern_buffer(src, *source_offset, &temporary, 0, *size)?;
                        (&temporary, 0)
                    } else {
                        (src, *source_offset)
                    };
                    if let Some(test) = &bindings.queries.predicate {
                        renderer.copy_modern_buffer_predicated(
                            src,
                            offset,
                            dst,
                            *destination_offset,
                            *size,
                            test,
                        )?;
                    } else {
                        renderer.copy_modern_buffer(
                            src,
                            offset,
                            dst,
                            *destination_offset,
                            *size,
                        )?;
                    }
                    destination.publish_mapped(
                        renderer,
                        *destination_offset..destination_offset + size,
                        deliver,
                    )?;
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "execution_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "draw/tests.rs"]
mod draw_tests;
