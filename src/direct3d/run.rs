use crate::graphics::Topology;

use super::{
    draw::span,
    execute::Operation,
    vertices::{FVF_TLVERTEX, FVF_VERTEX, multiply},
    *,
};

struct Execution {
    state: State,
    matrices: BTreeMap<u32, Matrix>,
    matrix_bindings: [Option<u32>; 3],
    light_states: [u32; 9],
    status: ExecuteStatus,
    clip_status: ClipStatus,
    stats: Statistics,
    output_vertices: Vec<Option<InputVertex>>,
    commands: Vec<Command>,
    retained_draw_bytes: usize,
    picks: Vec<PickRecord>,
    changed: BTreeSet<StateKey>,
}

impl Direct3d {
    pub(super) fn execute(
        &mut self,
        graphics: &mut Graphics,
        draw: &mut DirectDraw,
        device_handle: Handle,
        buffer_handle: Handle,
        viewport: Option<Handle>,
        pick: Option<Rect>,
    ) -> Result<()> {
        if pick.is_some_and(Rect::is_empty) {
            return Err(Direct3dError::INVALID_PARAMETERS);
        }
        let (plan, data) = {
            let buffer = object_mut(&mut self.execute_buffers, buffer_handle)?;
            if buffer.locked {
                return Err(Direct3dError::EXECUTE_LOCKED);
            }
            (
                buffer.plan().map_err(|_| Direct3dError::EXECUTE_FAILED)?,
                buffer.data,
            )
        };
        let buffer = object(&self.execute_buffers, buffer_handle)?;
        let device = self.device(device_handle)?;
        if device.immediate.is_some() {
            return Err(Direct3dError::IN_BEGIN);
        }
        let target = self.target(draw, device_handle, viewport)?;
        let mut state = self.state_with_viewport(device_handle, viewport)?;
        self.refresh_material(device_handle, &mut state)?;
        let size = target.texture.desc();
        check_viewport(&state, size.width, size.height)?;
        let mut run = Execution {
            state,
            matrices: device.matrices.clone(),
            matrix_bindings: device.matrix_bindings,
            light_states: device.light_states,
            status: data.status,
            clip_status: device.clip_status,
            stats: Statistics::default(),
            output_vertices: vec![None; data.vertex_count as usize],
            commands: Vec::new(),
            retained_draw_bytes: 0,
            picks: Vec::new(),
            changed: BTreeSet::new(),
        };
        let vertices = &buffer.bytes[plan.vertices.clone()];
        let mut next = 0usize;
        'program: loop {
            let instruction = plan
                .instructions
                .get(next)
                .ok_or(Direct3dError::EXECUTE_FAILED)?;
            next += 1;
            if let Some(
                Operation::Point { .. }
                | Operation::Line(_)
                | Operation::Triangle { .. }
                | Operation::Span { .. },
            ) = instruction.operations.first()
            {
                let lights = self.lights(device_handle, viewport, &run.state)?;
                execute_draw(
                    &mut run,
                    &lights,
                    target.clone(),
                    draw,
                    vertices,
                    instruction,
                    pick,
                )?;
                continue;
            }
            for operation in &instruction.operations {
                match *operation {
                    Operation::Exit => break 'program,
                    Operation::Branch {
                        mask,
                        value,
                        negate,
                        target,
                    } => {
                        let matches = run.status.status & mask == value;
                        if matches != negate
                            && let Some(target) = target
                        {
                            next = target;
                            break;
                        }
                    }
                    Operation::MatrixLoad {
                        destination,
                        source,
                    } => {
                        let value = *run
                            .matrices
                            .get(&source)
                            .ok_or(Direct3dError::INVALID_MATRIX)?;
                        set_execute_matrix(&mut run, destination, value)?;
                    }
                    Operation::MatrixMultiply {
                        destination,
                        left,
                        right,
                    } => {
                        let a = *run
                            .matrices
                            .get(&left)
                            .ok_or(Direct3dError::INVALID_MATRIX)?;
                        let b = *run
                            .matrices
                            .get(&right)
                            .ok_or(Direct3dError::INVALID_MATRIX)?;
                        set_execute_matrix(&mut run, destination, multiply(a, b))?;
                    }
                    Operation::SetTransform { state, matrix } => {
                        let value = *run
                            .matrices
                            .get(&matrix)
                            .ok_or(Direct3dError::INVALID_MATRIX)?;
                        run.state.set_matrix(state, value, false)?;
                        run.matrix_bindings[state as usize - 1] = Some(matrix);
                        run.changed.insert(StateKey::Transform(state));
                    }
                    Operation::SetLight { state, value } => {
                        run.changed.extend(light_state(
                            &self.materials,
                            &device.material_handles,
                            &mut run.state,
                            state,
                            value,
                        )?);
                        run.light_states[state as usize] = value;
                    }
                    Operation::SetRender { state, value } => {
                        if state == 1 {
                            run.state.textures[0] = if value == 0 {
                                None
                            } else {
                                let id = *device
                                    .texture_handles
                                    .get(&value)
                                    .ok_or(Direct3dError::WRONG_TEXTURE_FORMAT)?;
                                check_texture(draw, target.owner, id)?;
                                Some(id)
                            };
                            run.changed.insert(StateKey::Texture(0));
                        }
                        run.changed.extend(run.state.set_render(state, value)?);
                    }
                    Operation::ProcessVertices {
                        flags,
                        first,
                        destination,
                        count,
                    } => {
                        let lights = self.lights(device_handle, viewport, &run.state)?;
                        let format = match flags & 7 {
                            0 => FVF_VERTEX,
                            1 => FVF_LVERTEX,
                            _ => FVF_TLVERTEX,
                        };
                        let source = VertexFormat::new(format)?.decode(
                            &vertices[usize::from(first) * 32..],
                            count as usize,
                            32,
                        )?;
                        let mut transform =
                            transform_for(&run.state, &lights, size.width, size.height);
                        transform.lighting = flags & 7 == 0;
                        let processed = source
                            .into_iter()
                            .map(|vertex| transform.process(vertex))
                            .collect::<Result<Vec<_>>>()?;
                        if flags & 8 != 0 {
                            let extent = draw::update_clip_status(
                                &run.state,
                                ClipStatus {
                                    flags: 3,
                                    ..ClipStatus::default()
                                },
                                &processed,
                            );
                            if !processed.is_empty() {
                                run.status.flags |= 3;
                                run.status.status =
                                    (run.status.status & !0x00ff_ffff) | extent.status;
                                run.status.extent = [
                                    extent.extents[0].floor() as i32,
                                    extent.extents[2].floor() as i32,
                                    extent.extents[1].ceil() as i32,
                                    extent.extents[3].ceil() as i32,
                                ];
                            }
                        }
                        for (slot, value) in run.output_vertices[span(destination, count)]
                            .iter_mut()
                            .zip(processed)
                        {
                            let mut vertex = value.transformed()?;
                            if flags & 0x10 != 0
                                && let Some(previous) = slot
                            {
                                vertex.diffuse = previous.diffuse;
                                vertex.specular = previous.specular;
                            }
                            *slot = Some(vertex);
                        }
                        run.stats.vertices_processed =
                            run.stats.vertices_processed.saturating_add(count);
                    }
                    Operation::LoadTexture {
                        source,
                        destination,
                    } => {
                        let source = *device
                            .texture_handles
                            .get(&source)
                            .ok_or(Direct3dError::TEXTURE_LOAD_FAILED)?;
                        let destination = *device
                            .texture_handles
                            .get(&destination)
                            .ok_or(Direct3dError::TEXTURE_LOAD_FAILED)?;
                        let commands =
                            texture_load(draw, device.owner, source, destination, None, None)?;
                        if pick.is_none() {
                            run.commands.extend(commands);
                        }
                    }
                    Operation::SetStatus(status) => {
                        if status.flags & 1 != 0 {
                            run.status.status = status.status;
                        }
                        if status.flags & 2 != 0 {
                            run.status.extent = status.extent;
                        }
                        run.status.flags |= status.flags;
                    }
                    Operation::Point { .. }
                    | Operation::Line(_)
                    | Operation::Triangle { .. }
                    | Operation::Span { .. } => {
                        return Err(Direct3dError::EXECUTE_FAILED);
                    }
                }
            }
        }
        if pick.is_some() {
            self.device_mut(device_handle)?.picks = run.picks;
            return Ok(());
        }

        let device = self.device_mut(device_handle)?;
        let texture_keys = run
            .changed
            .iter()
            .copied()
            .filter(|key| {
                if let StateKey::Texture(stage) = *key {
                    device.state.textures[stage] != run.state.textures[stage]
                } else {
                    false
                }
            })
            .collect::<BTreeSet<_>>();
        retain_state_textures(draw, &texture_keys, &run.state)?;
        for &key in &texture_keys {
            if let StateKey::Texture(stage) = key
                && let Some(old) = device.state.textures[stage]
            {
                draw.release(old)?;
            }
        }
        run.state.viewport = device.state.viewport;
        device.state = run.state;
        device.light_states = run.light_states;
        device.matrix_bindings = run.matrix_bindings;
        device.matrices = run.matrices;
        device.stats.add(run.stats);
        device.clip_status = run.clip_status;
        device.changed(run.changed);
        for command in run.commands {
            graphics.record(command);
        }
        object_mut(&mut self.execute_buffers, buffer_handle)?
            .data
            .status = run.status;
        Ok(())
    }
}

fn set_execute_matrix(run: &mut Execution, handle: u32, value: Matrix) -> Result<()> {
    if !value.into_iter().flatten().all(f32::is_finite) {
        return Err(Direct3dError::INVALID_MATRIX);
    }
    let matrix = run
        .matrices
        .get_mut(&handle)
        .ok_or(Direct3dError::INVALID_MATRIX)?;
    *matrix = value;
    for (index, binding) in run.matrix_bindings.into_iter().enumerate() {
        if binding == Some(handle) {
            let state = index as u32 + 1;
            run.state.set_matrix(state, value, false)?;
            run.changed.insert(StateKey::Transform(state));
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn execute_draw(
    run: &mut Execution,
    lights: &[Light],
    target: SurfaceForDraw,
    draw: &DirectDraw,
    vertices: &[u8],
    instruction: &execute::Instruction,
    pick: Option<Rect>,
) -> Result<()> {
    let (primitive, opcode, stride) = match instruction.operations[0] {
        Operation::Point { .. } => (1, 1, 4),
        Operation::Line(_) => (2, 2, 4),
        Operation::Triangle { .. } => (4, 3, 8),
        Operation::Span { .. } => (1, 13, 4),
        _ => return Err(Direct3dError::EXECUTE_FAILED),
    };
    let mut packed = Vec::new();
    let mut indices = Vec::new();
    let mut mapping = BTreeMap::<usize, u16>::new();
    let mut primitive_count = 0_u32;
    let mut remember = if pick.is_some() {
        Vec::new()
    } else {
        Vec::with_capacity(instruction.operations.len().min(128))
    };
    for (record, op) in instruction.operations.iter().enumerate() {
        remember.clear();
        match *op {
            Operation::Point { first, count } | Operation::Span { first, count } => {
                remember.extend(span(first, u32::from(count)));
                primitive_count = primitive_count.saturating_add(u32::from(count));
            }
            Operation::Line(line) => {
                remember.extend(line.into_iter().map(usize::from));
                primitive_count += 1;
            }
            Operation::Triangle { indices, flags } => {
                remember.extend(indices.into_iter().map(usize::from));
                if run.state.get(8) != 3 && flags & 0x700 != 0 {
                    return Err(Direct3dError::CONFLICTING_RENDER_STATE);
                }
                primitive_count += 1;
            }
            _ => return Err(Direct3dError::EXECUTE_FAILED),
        }
        if let Some(rectangle) = pick {
            let input = remember
                .iter()
                .map(|&index| execution_vertex(run, vertices, index))
                .collect::<Result<Vec<_>>>()?;
            let result = prepare(
                &run.state,
                lights,
                target.clone(),
                draw,
                DrawInput {
                    primitive,
                    vertices: &input,
                    indices: None,
                },
                run.clip_status,
            )?;
            if let Some(command) = result.command
                && let Some(depth) = picked_depth(&command, rectangle)
            {
                run.picks.push(PickRecord {
                    opcode,
                    offset: instruction.offset + 4 + record as u32 * stride,
                    depth,
                });
            }
            continue;
        }
        if primitive_count > u16::MAX as u32 {
            return Err(Direct3dError::TOO_MANY_PRIMITIVES);
        }
        for &index in &remember {
            let mapped = if let Some(&mapped) = mapping.get(&index) {
                mapped
            } else {
                let mapped =
                    u16::try_from(packed.len()).map_err(|_| Direct3dError::TOO_MANY_VERTICES)?;
                packed.push(execution_vertex(run, vertices, index)?);
                mapping.insert(index, mapped);
                mapped
            };
            indices.push(mapped);
        }
    }
    if pick.is_some() {
        return Ok(());
    }
    let result = prepare(
        &run.state,
        lights,
        target,
        draw,
        DrawInput {
            primitive,
            vertices: &packed,
            indices: Some(&indices),
        },
        run.clip_status,
    )?;
    if let Some(command) = result.command {
        let bytes = std::mem::size_of_val(command.vertices.as_slice())
            + std::mem::size_of_val(command.indices.as_slice());
        run.retained_draw_bytes += bytes;
        if run.retained_draw_bytes > 128 * 1024 * 1024 {
            return Err(Direct3dError::OUT_OF_MEMORY);
        }
        run.commands.push(Command::Draw(command));
    }
    run.clip_status = result.clip_status;
    match opcode {
        1 => run.stats.points_drawn = run.stats.points_drawn.saturating_add(primitive_count),
        2 => run.stats.lines_drawn = run.stats.lines_drawn.saturating_add(primitive_count),
        3 => run.stats.triangles_drawn = run.stats.triangles_drawn.saturating_add(primitive_count),
        _ => run.stats.spans_drawn = run.stats.spans_drawn.saturating_add(primitive_count),
    }
    Ok(())
}

fn execution_vertex(run: &mut Execution, bytes: &[u8], index: usize) -> Result<InputVertex> {
    let slot = &mut run.output_vertices[index];
    if let Some(vertex) = slot {
        return Ok(*vertex);
    }
    let format = VertexFormat::new(FVF_TLVERTEX)?;
    let vertex = format.decode(&bytes[index * 32..], 1, 32)?[0];
    *slot = Some(vertex);
    Ok(vertex)
}

fn picked_depth(command: &crate::graphics::Draw, rectangle: Rect) -> Option<f32> {
    let width = match command.topology {
        Topology::PointList => 1,
        Topology::LineList => 2,
        Topology::TriangleList => 3,
    };
    let shape = command.target.desc();
    let mut best = None::<f32>;
    let mut polygon = Vec::<[f32; 3]>::with_capacity(7);
    let mut scratch = Vec::<[f32; 3]>::with_capacity(7);
    for primitive in command.indices.chunks_exact(width) {
        polygon.clear();
        polygon.extend(primitive.iter().filter_map(|&index| {
            let [x, y, z, w] = command.vertices[index as usize].position;
            (w != 0.0).then_some([
                (x / w + 1.0) * shape.width as f32 * 0.5 - 0.5,
                (1.0 - y / w) * shape.height as f32 * 0.5 - 0.5,
                z / w,
            ])
        }));
        if polygon.len() != width {
            continue;
        }
        if width == 3 {
            let [a, b, c] = [polygon[0], polygon[1], polygon[2]];
            let sign = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
            if sign == 0.0
                || command.state.cull_mode == 2 && sign > 0.0
                || command.state.cull_mode == 3 && sign < 0.0
            {
                continue;
            }
        }
        for (axis, bound, direction) in [
            (0, rectangle.left, 1.0),
            (0, rectangle.right, -1.0),
            (1, rectangle.top, 1.0),
            (1, rectangle.bottom, -1.0),
        ] {
            let Some(&last) = polygon.last() else {
                break;
            };
            scratch.clear();
            let mut previous = last;
            let mut prev = (previous[axis] - bound as f32) * direction;
            for &current in &polygon {
                let distance = (current[axis] - bound as f32) * direction;
                if (distance < 0.0) != (prev < 0.0) {
                    let t = prev / (prev - distance);
                    scratch.push(std::array::from_fn(|i| {
                        previous[i] + (current[i] - previous[i]) * t
                    }));
                }
                if distance >= 0.0 {
                    scratch.push(current);
                }
                previous = current;
                prev = distance;
            }
            std::mem::swap(&mut polygon, &mut scratch);
        }
        for vertex in &polygon {
            best = Some(best.map_or(vertex[2], |prior| prior.min(vertex[2])));
        }
    }
    best
}
