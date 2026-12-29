use super::{Renderer, Result, uniform};
use crate::{
    graphics::{
        modern::{BufferData, Draw, StorageView, VertexFormat, VertexInput},
        programmable::{Assembly, IndexWidth},
    },
    shaders::dxbc::{
        BUFFER_SRV_PAGE_EDGE, BUFFER_SRV_SLOTS, PixelBufferArena, RESIDENT_STAGE_SRV_BASES,
        ResourceStage, STORAGE_BOUNDS_BINDING, Shader, StorageUse, SystemValue, raster_srv_binding,
    },
    webgpu::{
        compute::stage_buffers,
        modern::{InlineArena, InlineArenaMode},
    },
};
use std::{fmt::Write, rc::Rc};

const STREAM_BINDING: u32 = 32;
const INDEX_BINDING: u32 = 64;
pub(super) const GEOMETRY_CONSTANTS_BINDING: u32 = 66;

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
pub(super) enum Mode {
    Direct {
        indexed: bool,
    },
    Arena {
        indexed: bool,
        arena: InlineArenaMode,
    },
    Tessellation {
        indexed: bool,
        pooled: bool,
        geometry_bytes: u32,
        domain_bytes: u32,
        arena: Option<InlineArenaMode>,
    },
    Geometry {
        indexed: bool,
        workspace_bytes: u32,
        arena: Option<InlineArenaMode>,
    },
}

impl Mode {
    pub(super) fn direct_storage(draw: &Draw<'_>) -> u32 {
        input_layouts(draw).len() as u32 + u32::from(draw.indices.is_some())
    }

    fn arena(self) -> Option<InlineArenaMode> {
        match self {
            Self::Arena { arena, .. } => Some(arena),
            Self::Tessellation { arena, .. } | Self::Geometry { arena, .. } => arena,
            Self::Direct { .. } => None,
        }
    }

    fn indexed(self) -> bool {
        match self {
            Self::Direct { indexed }
            | Self::Arena { indexed, .. }
            | Self::Tessellation { indexed, .. }
            | Self::Geometry { indexed, .. } => indexed,
        }
    }

    pub(super) fn workspace_bytes(self) -> u64 {
        match self {
            Self::Tessellation {
                pooled: true,
                geometry_bytes,
                domain_bytes,
                ..
            } => {
                crate::webgpu::tessellation::RESIDENT_MESH_BYTES
                    + u64::from(geometry_bytes)
                    + u64::from(domain_bytes)
            }
            Self::Geometry {
                workspace_bytes, ..
            } => u64::from(workspace_bytes),
            _ => 0,
        }
    }

    pub(super) fn composed_geometry(self) -> bool {
        matches!(self, Self::Tessellation { geometry_bytes, .. } if geometry_bytes != 0)
    }

    pub(super) fn storage(self, draw: &Draw<'_>) -> u32 {
        let ia = match self.arena() {
            Some(InlineArenaMode::Buffer) => 1,
            Some(InlineArenaMode::Paged) => 0,
            None => Self::direct_storage(draw),
        };
        let geometry_constants = u32::from(
            (matches!(self, Self::Geometry { .. }) || self.composed_geometry())
                && geometry_constant_bytes(draw) != 0,
        );
        ia + geometry_constants
    }

    pub(super) fn uniforms(self, draw: &Draw<'_>) -> u32 {
        u32::from(self.arena().is_some() || Self::direct_storage(draw) != 0)
    }

    pub(super) fn paged(self) -> bool {
        self.arena() == Some(InlineArenaMode::Paged)
    }
}

fn geometry_constants<'a>(
    draw: &Draw<'a>,
) -> impl Iterator<Item = (Option<&'a crate::graphics::modern::BufferMemory>, u64)> + use<'a> {
    let tessellated = draw.tessellation.is_some();
    draw.geometry.into_iter().flat_map(move |geometry| {
        let shader = geometry.pipeline.stage.shader().unwrap();
        let vertex = if tessellated {
            &[]
        } else {
            geometry.pipeline.capture.constant_buffers()
        };
        [
            (vertex, geometry.vertex_constants),
            (shader.constant_buffers(), geometry.geometry_constants),
        ]
        .into_iter()
        .flat_map(|(used, bound)| {
            used.iter().map(move |constant| {
                let memory = bound.get(constant.slot as usize).and_then(Option::as_ref);
                (memory, u64::from(constant.registers) * 16)
            })
        })
    })
}

pub(super) fn geometry_constant_bytes(draw: &Draw<'_>) -> u64 {
    geometry_constants(draw).map(|(_, size)| size).sum()
}

pub(super) fn input_layouts<'a>(draw: &'a Draw<'_>) -> &'a [VertexInput] {
    if let Some(tessellation) = draw.tessellation {
        &tessellation.pipeline.inputs
    } else if let Some(geometry) = draw.geometry {
        &geometry.pipeline.inputs
    } else {
        draw.pipeline.inputs()
    }
}

pub(super) struct DrawBindings {
    streams: Vec<wgpu::Buffer>,
    index: Option<wgpu::Buffer>,
    params: Option<wgpu::Buffer>,
    arena: Option<Rc<InlineArena>>,
    stage_buffers: stage_buffers::PreparedResidentStages,
    geometry_constants: Option<wgpu::Buffer>,
}

pub(super) fn vertex_buffer_inputs<'a>(
    draw: &'a Draw<'_>,
) -> (&'a [StorageUse], &'a [Option<StorageView>]) {
    let uses = draw
        .tessellation
        .and_then(|tessellation| tessellation.pipeline.resident.as_ref())
        .or_else(|| {
            draw.geometry
                .and_then(|geometry| geometry.pipeline.resident.as_ref())
        })
        .map_or(draw.pipeline.buffer_srvs[0].as_slice(), |resident| {
            resident.vertex.resident_buffer_srvs()
        });
    (uses, draw.buffer_srvs[0])
}

pub(in crate::webgpu) fn resident_stage_buffer_inputs<'a>(
    draw: &Draw<'a>,
    vertex: &'a [StorageUse],
) -> [stage_buffers::ResidentStage<'a>; 4] {
    let hull = draw
        .tessellation
        .map_or((ResourceStage::Hull, &[][..], &[][..]), |tessellation| {
            (
                ResourceStage::Hull,
                tessellation.pipeline.hull.storage_buffers(),
                tessellation.hull_buffers,
            )
        });
    let domain =
        draw.tessellation
            .map_or((ResourceStage::Domain, &[][..], &[][..]), |tessellation| {
                (
                    ResourceStage::Domain,
                    tessellation.pipeline.domain.storage_buffers(),
                    tessellation.domain_buffers,
                )
            });
    let geometry = draw
        .geometry
        .and_then(|geometry| {
            Some((
                ResourceStage::Geometry,
                geometry.pipeline.stage.shader()?.storage_buffers(),
                geometry.shader_resources,
            ))
        })
        .unwrap_or((ResourceStage::Geometry, &[], &[]));
    let direct = [
        raster_srv_binding(0, 0),
        raster_srv_binding(0, BUFFER_SRV_SLOTS as u32),
    ];
    let vertex = stage_buffers::ResidentStage {
        stage: ResourceStage::Vertex,
        declarations: vertex,
        views: draw.buffer_srvs[0],
        direct,
        packed: [
            crate::shaders::dxbc::CAPTURE_SRV_ARENA_BINDING,
            STORAGE_BOUNDS_BINDING,
        ],
    };
    let [hull, domain, geometry] = std::array::from_fn(|index| {
        let (stage, declarations, views) = [hull, domain, geometry][index];
        let base = RESIDENT_STAGE_SRV_BASES[index];
        let bindings = [base, base + BUFFER_SRV_SLOTS as u32];
        stage_buffers::ResidentStage {
            stage,
            declarations,
            views,
            direct: bindings,
            packed: bindings,
        }
    });
    [vertex, hull, domain, geometry]
}

pub(super) fn direct_vertex_buffers_fit(limits: &wgpu::Limits) -> bool {
    raster_srv_binding(0, BUFFER_SRV_SLOTS as u32) < limits.max_bindings_per_bind_group
}

impl DrawBindings {
    pub(super) fn new(
        renderer: &mut Renderer,
        encoder: &mut wgpu::CommandEncoder,
        draw: &Draw<'_>,
        (mode, buffer_modes, stage_buffers): (
            Mode,
            [PixelBufferArena; 5],
            stage_buffers::PreparedResidentStages,
        ),
        pending_arena: &mut Option<Rc<InlineArena>>,
    ) -> Result<Self> {
        let mut bindings = Self {
            streams: Vec::new(),
            index: None,
            params: None,
            arena: None,
            stage_buffers,
            geometry_constants: None,
        };
        let geometry = matches!(mode, Mode::Geometry { .. }) || mode.composed_geometry();
        let constants_bytes = if geometry {
            geometry_constant_bytes(draw)
        } else {
            0
        };
        if constants_bytes != 0 {
            let cache = &mut renderer.software.draw.geometry_constant_arena;
            if cache
                .as_ref()
                .is_none_or(|buffer| buffer.size() < constants_bytes)
            {
                *cache = Some(renderer.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("Direct3D resident geometry constants"),
                    size: constants_bytes,
                    usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                }));
            }
            let arena = cache.as_ref().unwrap().clone();
            let mut offset = 0;
            for (memory, size) in geometry_constants(draw) {
                let source = renderer.compute_uniform(memory, size)?;
                encoder.copy_buffer_to_buffer(&source, 0, &arena, offset, size);
                offset += size;
            }
            bindings.geometry_constants = Some(arena);
        }
        let (declarations, _) = vertex_buffer_inputs(draw);
        let stages = resident_stage_buffer_inputs(draw, declarations);
        let modes = [
            buffer_modes[0],
            buffer_modes[2],
            buffer_modes[3],
            buffer_modes[4],
        ];
        bindings
            .stage_buffers
            .prepare(renderer, encoder, stages, modes)?;
        if let Some(arena) = mode.arena() {
            bindings.arena = Some(prepare_input_arena(
                renderer,
                draw,
                arena,
                encoder,
                pending_arena,
            )?);
            return Ok(bindings);
        }
        let mut values = Vec::new();
        let streams = input_layouts(draw)
            .iter()
            .map(|layout| {
                let Some(stream) = draw
                    .streams
                    .get(layout.slot as usize)
                    .and_then(Option::as_ref)
                else {
                    values.push([0; 4]);
                    return Ok(renderer.software.draw.empty_count.as_ref().unwrap().clone());
                };
                values.push([stream.byte_offset, stream.stride, stream.data.size(), 0]);
                source_buffer(renderer, &stream.data)
            })
            .collect::<Result<Vec<_>>>()?;
        let index = draw
            .indices
            .map(|index| {
                values.push([
                    index.byte_offset,
                    index_width(index.format),
                    index.data.size(),
                    index.byte_offset,
                ]);
                source_buffer(renderer, &index.data)
            })
            .transpose()?;
        let params = if values.is_empty() {
            None
        } else {
            let cache = &mut renderer.software.draw.inline_input;
            if cache.as_ref().is_none_or(|(current, _)| *current != values) {
                let buffer = uniform(&renderer.device, values.as_flattened());
                *cache = Some((values, buffer));
            }
            Some(cache.as_ref().unwrap().1.clone())
        };
        bindings.streams = streams;
        bindings.index = index;
        bindings.params = params;
        Ok(bindings)
    }

    pub(super) fn append<'a>(&'a self, entries: &mut Vec<wgpu::BindGroupEntry<'a>>) {
        if let Some(arena) = &self.geometry_constants {
            entries.push(wgpu::BindGroupEntry {
                binding: GEOMETRY_CONSTANTS_BINDING,
                resource: arena.as_entire_binding(),
            });
        }
        self.stage_buffers.append(entries);
        if let Some(arena) = &self.arena {
            arena.append(entries, 5, 0);
            return;
        }
        if let Some(params) = &self.params {
            entries.push(wgpu::BindGroupEntry {
                binding: 5,
                resource: params.as_entire_binding(),
            });
        }
        entries.extend(
            self.streams
                .iter()
                .enumerate()
                .map(|(i, buffer)| wgpu::BindGroupEntry {
                    binding: STREAM_BINDING + i as u32,
                    resource: buffer.as_entire_binding(),
                }),
        );
        if let Some(buffer) = &self.index {
            entries.push(wgpu::BindGroupEntry {
                binding: INDEX_BINDING,
                resource: buffer.as_entire_binding(),
            });
        }
    }
}

pub(in crate::webgpu) fn prepare_input_arena(
    renderer: &mut Renderer,
    draw: &Draw<'_>,
    arena: InlineArenaMode,
    encoder: &mut wgpu::CommandEncoder,
    pending: &mut Option<Rc<InlineArena>>,
) -> Result<Rc<InlineArena>> {
    let layouts = input_layouts(draw);
    let cached = pending
        .iter()
        .chain(&renderer.software.draw.inline_arena)
        .find(|prepared| prepared.matches(draw, layouts, arena));
    if let Some(cached) = cached {
        return Ok(cached.clone());
    }
    let prepared = Rc::new(renderer.software_inline_arena(draw, layouts, arena, encoder)?);
    *pending = Some(prepared.clone());
    Ok(prepared)
}

fn source_buffer(renderer: &mut Renderer, data: &BufferData) -> Result<wgpu::Buffer> {
    match data {
        BufferData::Host(bytes) => renderer.bind_program_buffer(bytes),
        BufferData::Device(memory) => renderer.realize_buffer_memory(memory),
    }
}

fn index_width(format: IndexWidth) -> u32 {
    match format {
        IndexWidth::U16 => 2,
        IndexWidth::U32 => 4,
    }
}

pub(super) fn direct_buffers_fit(draw: &Draw<'_>, limit: u64) -> bool {
    draw.indices
        .into_iter()
        .map(|index| &index.data)
        .chain(input_layouts(draw).iter().filter_map(|layout| {
            draw.streams
                .get(layout.slot as usize)
                .and_then(Option::as_ref)
                .map(|stream| &stream.data)
        }))
        .all(|data| u64::from(data.size()).next_multiple_of(4) <= limit)
}

pub(super) fn eligible(draw: &Draw<'_>, shader: &Shader) -> bool {
    draw.indices
        .is_none_or(|index| index.byte_offset.is_multiple_of(index_width(index.format)))
        && input_layouts(draw).iter().all(|layout| {
            draw.streams
                .get(layout.slot as usize)
                .and_then(Option::as_ref)
                .is_none_or(|stream| {
                    stream.slot == layout.slot && stream.per_instance == layout.per_instance
                })
                && layout.attributes.iter().any(|attribute| {
                    shader.inputs().iter().any(|input| {
                        input.system_value == SystemValue::Arbitrary
                            && input.location == attribute.location
                    })
                })
        })
        && shader
            .inputs()
            .iter()
            .all(|input| match input.system_value {
                SystemValue::Arbitrary => input_layouts(draw).iter().any(|layout| {
                    layout
                        .attributes
                        .iter()
                        .any(|attribute| attribute.location == input.location)
                }),
                SystemValue::VertexId | SystemValue::InstanceId => true,
                _ => false,
            })
}

pub(super) fn passthrough_geometry<'a>(
    draw: &Draw<'a>,
) -> Option<crate::graphics::modern::GeometryDraw<'a>> {
    let geometry = draw.geometry?;
    (draw.tessellation.is_none()
        && geometry.pipeline.stage.shader().is_none()
        && (matches!(
            geometry.pipeline.topology,
            crate::graphics::modern::InputTopology::Adjacency(_)
        ) || geometry
            .pipeline
            .resident
            .as_ref()
            .is_some_and(|stages| stages.vertex.has_unordered_access())))
    .then_some(geometry)
}

pub(super) fn shader_source(
    draw: &Draw<'_>,
    shader: &Shader,
    mode: Mode,
    addressed: bool,
) -> String {
    use crate::graphics::modern::{Adjacency, InputTopology};
    let mut source = if draw
        .pipeline
        .software
        .as_ref()
        .is_some_and(|s| s.mesh.is_some())
    {
        mesh_inputs(shader)
    } else {
        fetch_source(draw, shader, mode, addressed)
    };
    let [width, step, flags] =
        match passthrough_geometry(draw).map(|geometry| geometry.pipeline.topology) {
            Some(InputTopology::Adjacency(Adjacency::LineList)) => [4, 4, 4],
            Some(InputTopology::Adjacency(Adjacency::LineStrip)) => [4, 1, 5],
            Some(InputTopology::Adjacency(Adjacency::TriangleList)) => [6, 6, 8],
            Some(InputTopology::Adjacency(Adjacency::TriangleStrip)) => [6, 2, 9],
            _ => [0, 1, 0],
        };
    writeln!(
        source,
        "const SOFTWARE_ADJACENCY_WIDTH = {width}u;
const SOFTWARE_ADJACENCY_STEP = {step}u;
const SOFTWARE_ADJACENCY_FLAGS = {flags}u;"
    )
    .unwrap();
    source.push_str(include_str!("../../../graphics/ia_primitive.wgsl"));
    source.push_str(include_str!("inline_vertices.wgsl"));
    source
}

// The only stream is the amplification output. Vertex and index words
// are owned by the workgroup and are reused after each child retires.
fn mesh_inputs(shader: &Shader) -> String {
    let mut source = format!("
@group(0) @binding(5) var<uniform> inline_metadata: array<vec4u, 1>;
@group(0) @binding({STREAM_BINDING}) var<storage, read> mesh_parents: array<u32>;
fn mesh_parent_word(word: u32) -> u32 {{ return mesh_parents[(inline_metadata[0].x >> 2u) + word]; }}
const SOFTWARE_INLINE_INDEXED = true;
const SOFTWARE_INLINE_STRIP = false;
fn inline_index(row: u32) -> u32 {{ return mesh_indices[row]; }}
fn inline_is_cut(raw: u32) -> bool {{ return false; }}
fn software_inline_vertex(raw: u32, instance: u32) -> array<vec4u, 32> {{
    var values: array<vec4u, 32>;
    let base = raw * MESH_VERTEX_WORDS;
");
    for input in shader.inputs() {
        let slot = input.location;
        writeln!(source, "for (var i = 0u; i < 4u; i++) {{ values[{slot}][i] = mesh_vertices[base + {slot}u * 4u + i]; }}").unwrap();
    }
    source.push_str("return dx_software_vertex(values);\n}\n");
    source
}

pub(super) fn fetch_source(
    draw: &Draw<'_>,
    shader: &Shader,
    mode: Mode,
    addressed: bool,
) -> String {
    input_source(draw, shader, mode, [5, 0], "captured_arguments", addressed)
}

pub(in crate::webgpu) fn capture_fetch_source(
    draw: &Draw<'_>,
    shader: &Shader,
    arena: InlineArenaMode,
    bindings: [u32; 2],
) -> String {
    let mode = Mode::Arena {
        indexed: draw.indices.is_some(),
        arena,
    };
    let mut result = input_source(
        draw,
        shader,
        mode,
        bindings,
        "dx_capture_result.arguments",
        false,
    );
    result.push_str("fn dx_capture_index(row: u32) -> u32 { return inline_index(row); }\n");
    result
}

pub(in crate::webgpu) fn capture_index_source(
    arena: InlineArenaMode,
    [metadata, data]: [u32; 2],
) -> String {
    let mut source =
        format!("@group(0) @binding({metadata}) var<uniform> inline_metadata: array<vec4u, 33>;\n");
    emit_arena_words(&mut source, arena, data);
    source.push_str(include_str!("inline_arena_index.wgsl"));
    source.push_str("fn dx_capture_index(row: u32) -> u32 { return inline_arena_index(dx_capture_result.arguments[2] + row); }\n");
    source
}

fn emit_arena_words(source: &mut String, mode: InlineArenaMode, data: u32) {
    if mode.paged() {
        let words_per_page = BUFFER_SRV_PAGE_EDGE * BUFFER_SRV_PAGE_EDGE;
        writeln!(source, "@group(0) @binding({data}) var inline_arena: texture_2d_array<u32>;
fn inline_word_at(word: u32) -> u32 {{
    let xy = vec2i(i32(word % {BUFFER_SRV_PAGE_EDGE}u), i32((word / {BUFFER_SRV_PAGE_EDGE}u) % {BUFFER_SRV_PAGE_EDGE}u));
    return textureLoad(inline_arena, xy, i32(word / {words_per_page}u), 0).x;
}}").unwrap();
    } else {
        writeln!(source, "@group(0) @binding({data}) var<storage, read> inline_arena: array<u32>;\nfn inline_word_at(word: u32) -> u32 {{ return inline_arena[word]; }}").unwrap();
    }
}

fn input_source(
    draw: &Draw<'_>,
    shader: &Shader,
    mode: Mode,
    [metadata, data]: [u32; 2],
    packet: &str,
    addressed: bool,
) -> String {
    let mut source = String::from(concat!(
        include_str!("../../../graphics/ia_vertex.wgsl"),
        include_str!("inline_fetch.wgsl"),
    ));
    writeln!(
        source,
        "fn inline_argument(slot: u32) -> u32 {{ return {packet}[slot]; }}"
    )
    .unwrap();
    let layouts = input_layouts(draw);
    let indexed = mode.indexed();
    let arena = mode.arena().is_some();
    let topology = passthrough_geometry(draw)
        .and_then(|geometry| match geometry.pipeline.topology {
            crate::graphics::modern::InputTopology::Regular(assembly) => Some(assembly),
            _ => None,
        })
        .unwrap_or(draw.pipeline.topology);
    let strip = matches!(topology, Assembly::LineStrip | Assembly::TriangleStrip);
    let params = if arena {
        33
    } else {
        layouts.len() + usize::from(indexed)
    };
    if params != 0 {
        writeln!(
            source,
            "@group(0) @binding({metadata}) var<uniform> inline_metadata: array<vec4u, {params}>;"
        )
        .unwrap();
    }
    writeln!(
        source,
        "const SOFTWARE_INLINE_INDEXED = {indexed};\nconst SOFTWARE_INLINE_STRIP = {strip};"
    )
    .unwrap();
    if let Some(mode) = mode.arena() {
        emit_arena_words(&mut source, mode, data);
        source.push_str(include_str!("inline_arena.wgsl"));
    }
    let record_index = if addressed {
        "if draw_records[32u] != 0u { return record_index(inline_argument(2u) + row); }"
    } else {
        ""
    };
    if arena && indexed {
        source.push_str(include_str!("inline_arena_index.wgsl"));
        writeln!(source,"fn inline_index(row: u32) -> u32 {{ {record_index} return inline_arena_index(inline_argument(2u) + row); }}").unwrap();
    } else if indexed {
        writeln!(
            source,
            "@group(0) @binding({INDEX_BINDING}) var<storage, read> dx_ia_indices: array<u32>;"
        )
        .unwrap();
        source.push_str(include_str!("../../../graphics/ia_index.wgsl"));
        writeln!(source, "fn inline_index(row: u32) -> u32 {{ {record_index} return dx_ia_index(inline_argument(2u) + row, inline_metadata[{}u]); }}\n", layouts.len()).unwrap();
    } else {
        source.push_str("fn inline_index(row: u32) -> u32 { return row; }\n");
    }
    if indexed && draw.pipeline.index_cut {
        let (slot, lane) = if arena {
            (32, "w")
        } else {
            (layouts.len(), "y")
        };
        let dynamic_cut = if addressed {
            "if draw_records[32u] != 0u { return raw == select(65535u, 0xffffffffu, record_view(32u).w == 4u); }"
        } else {
            ""
        };
        writeln!(source, "fn inline_is_cut(raw: u32) -> bool {{ {dynamic_cut} return raw == select(65535u, 0xffffffffu, inline_metadata[{slot}u].{lane} == 4u); }}").unwrap();
    } else {
        source.push_str("fn inline_is_cut(raw: u32) -> bool { return false; }\n");
    }
    for (index, _) in layouts.iter().enumerate().filter(|_| !arena) {
        let binding = STREAM_BINDING + index as u32;
        writeln!(source, "
@group(0) @binding({binding}) var<storage, read> inline_stream_{index}: array<u32>;
fn inline_word_{index}(address: u32) -> u32 {{
    let index = address / 4u;
    let shift = (address % 4u) * 8u;
    let first = inline_stream_{index}[index];
    if shift == 0u || index + 1u >= arrayLength(&inline_stream_{index}) {{ return first >> shift; }}
    return dx_ia_join_words(first, inline_stream_{index}[index + 1u], shift);
}}
fn inline_attribute_{index}(row: u32, field: u32, size: u32, format: u32, components: u32, default_w: u32) -> vec4u {{
    let bounds = inline_metadata[{index}];
    let address = bounds.x + row * bounds.y + field;
    if size > bounds.z || address < bounds.x || address > bounds.z - size {{
        return vec4u(0u, 0u, 0u, select(default_w, 0u, components == 4u));
    }}
    var words = vec4u(0u);
    for (var word = 0u; word < (size + 3u) / 4u; word++) {{
        words[word] = inline_word_{index}(address + word * 4u);
    }}
    return inline_decode(words, format, components, default_w);
}}").unwrap();
    }
    source.push_str("\nfn software_inline_inputs(vertex: vec2u, instance: u32) -> array<vec4u, 32> {\nvar values: array<vec4u, 32>;\n");
    for input in shader.inputs() {
        let slot = input.location;
        match input.system_value {
            SystemValue::Arbitrary => {
                let (index, layout, attribute) = layouts
                    .iter()
                    .enumerate()
                    .find_map(|(index, layout)| {
                        layout
                            .attributes
                            .iter()
                            .find(|attribute| attribute.location == slot)
                            .map(|attribute| (index, layout, attribute))
                    })
                    .expect("inline vertex input was qualified");
                let step = draw.pipeline.instance_step_rate(layout.slot).unwrap();
                let row = if layout.per_instance {
                    let start = if indexed { 4 } else { 3 };
                    if step == 0 {
                        format!("inline_argument({start}u)")
                    } else {
                        format!("inline_argument({start}u) + instance / {step}u")
                    }
                } else {
                    "vertex.x".into()
                };
                let format = match attribute.format {
                    VertexFormat::Packed(format) => format.encoding(),
                    VertexFormat::Uint8x4 => 1,
                    VertexFormat::Unorm8x4 => 2,
                    VertexFormat::Sint16x2 | VertexFormat::Sint16x4 => 3,
                    VertexFormat::Snorm16x2 | VertexFormat::Snorm16x4 => 4,
                    _ => 0,
                };
                let default_w =
                    if input.component_type == crate::shaders::dxbc::ComponentType::Float {
                        1.0f32.to_bits()
                    } else {
                        1
                    };
                let fetch = if arena {
                    format!("inline_arena_attribute({}u, {row}", layout.slot)
                } else {
                    format!("inline_attribute_{index}({row}")
                };
                if addressed {
                    writeln!(source,"if draw_records[{0}u] != 0u {{ values[{slot}] = record_attribute({0}u, {row}, {1}u, {2}u, {format}u, {3}u, {default_w}u); }} else {{", layout.slot, attribute.offset, attribute.format.bytes(), attribute.format.components()).unwrap();
                }
                writeln!(
                    source,
                    "values[{slot}] = {fetch}, {}u, {}u, {format}u, {}u, {default_w}u);",
                    attribute.offset,
                    attribute.format.bytes(),
                    attribute.format.components()
                )
                .unwrap();
                if addressed {
                    source.push_str("}\n");
                }
            }
            SystemValue::VertexId | SystemValue::InstanceId => {
                let value = if input.system_value == SystemValue::VertexId {
                    "vertex.y"
                } else {
                    "instance"
                };
                writeln!(
                    source,
                    "values[{slot}][{}u] = {value};",
                    input.mask.trailing_zeros()
                )
                .unwrap();
            }
            _ => unreachable!("invalid vertex input"),
        }
    }
    source.push_str("return values;\n}\n");
    source
}

// Both the packed and the separate constant files expose the same register
// arrays. Keep the existing backing for the unmodified part of every row.
pub(super) fn address_constants(source: &mut String, draw: &Draw<'_>) {
    for cb in draw.pipeline.constant_buffers() {
        let stage = match cb.stage {
            crate::shaders::ShaderStage::Vertex => "vs",
            crate::shaders::ShaderStage::Pixel => "ps",
        };
        let field = format!("cb_{stage}_{}", cb.slot);
        let from = format!("{field}[");
        let accessor = format!("indirect_{}(", cb.binding());
        let mut object = None;
        while let Some(i) = source.rfind(&from) {
            let start = source[..i]
                .rfind(|c: char| !c.is_ascii_alphanumeric() && c != '.' && c != '_')
                .map_or(0, |j| j + 1);
            object.get_or_insert_with(|| source[start..i + field.len()].to_owned());
            let first = i + from.len();
            let mut depth = 1;
            let end = source[first..]
                .bytes()
                .position(|b| {
                    depth += i32::from(b == b'[') - i32::from(b == b']');
                    depth == 0
                })
                .expect("generated constant register");
            source.replace_range(first + end..first + end + 1, ")");
            source.replace_range(start..first, &accessor);
        }
        if let Some(name) = object {
            writeln!(source,"fn {accessor}index:u32)->vec4u {{return record_constant({}u,index,{name}[index]);}}",cb.binding()).unwrap();
        }
    }
}

pub(super) fn address_storage(source: &mut String, draw: &Draw<'_>, pixel: PixelBufferArena) {
    use crate::graphics::CountedIndirect;
    let mut bind = |table: &str, index: u32, slot: u32| {
        let bounds = format!("{table}[{index}]");
        *source = source.replace(&bounds, &format!("record_storage({slot}u, {bounds})"));
    };
    let stages = resident_stage_buffer_inputs(draw, &draw.pipeline.buffer_srvs[0]);
    for (stage, table) in stages.into_iter().zip([
        "vs_srv_bounds",
        "hs_srv_bounds",
        "ds_srv_bounds",
        "gs_srv_bounds",
    ]) {
        for srv in stage.declarations {
            let root = CountedIndirect::srv_root(stage.stage, srv.slot);
            bind(table, srv.slot, root);
            if stage.stage == ResourceStage::Vertex {
                bind("dx_vertex_bounds", srv.slot, root);
            }
        }
    }
    let direct = pixel == PixelBufferArena::Direct;
    for srv in &draw.pipeline.buffer_srvs[1] {
        bind(
            if direct { "ps_srv_bounds" } else { "cs_bounds" },
            srv.slot,
            CountedIndirect::srv_root(ResourceStage::Pixel, srv.slot),
        );
    }
    for uav in &draw.pipeline.pixel_uavs {
        bind(
            "cs_bounds",
            if direct { uav.slot } else { uav.bounds_index() },
            CountedIndirect::uav_root(uav.slot),
        );
    }
}
