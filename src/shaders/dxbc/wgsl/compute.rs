use super::{
    BITS, Registers, emit_constants, emit_numeric_helpers, emit_program, lane, source_bits,
};
use crate::shaders::dxbc::{
    AtomicTexturePages, BUFFER_SRV_SLOTS, COMPUTE_BOUNDS_COUNT, COMPUTE_UAV_ARENA_BASE,
    EXTENDED_STAGE_SRV_GROUP, PackedUavs, STORAGE_BOUNDS_BINDING, STORAGE_COUNTERS_BINDING,
    STORAGE_TEXTURE_ATOMIC_DATA_BASE, STORAGE_TEXTURE_METADATA, Shader, Stage, StorageAccess,
    StorageKind, StorageTextureFormat, StorageTextureUse, StorageUse, TextureComponent,
    TextureDimension, UAV_SLOTS, atomic_texture_buffer_count,
    tokens::{AtomicOp, ComputeInput, Register, Source, Storage},
};
use std::fmt::Write;

mod atomic;
mod fence_schedule;
#[cfg(any(test, target_arch = "wasm32"))]
pub(super) mod mesh;
mod packed;
pub(super) use atomic::evaluate as evaluate_atomic;

fn input(input: ComputeInput) -> (&'static str, &'static str, &'static str) {
    match input {
        ComputeInput::Dispatch => ("global_invocation_id", "cs_dispatch", "vec3<u32>"),
        ComputeInput::Group => ("workgroup_id", "cs_group", "vec3<u32>"),
        ComputeInput::Local => ("local_invocation_id", "cs_local", "vec3<u32>"),
        ComputeInput::Index => ("local_invocation_index", "cs_index", "u32"),
    }
}

pub(super) fn input_vector(kind: ComputeInput) -> String {
    let (_, name, _) = input(kind);
    if kind == ComputeInput::Index {
        format!("{BITS}({name}, 0u, 0u, 0u)")
    } else {
        format!("{BITS}({name}, 0u)")
    }
}

pub(super) fn storage_address(
    registers: Registers,
    address: Source,
    offset: Option<Source>,
) -> (String, String) {
    (
        format!("{}.x", source_bits(address, registers)),
        offset.map_or_else(
            || "0u".into(),
            |offset| format!("{}.x", source_bits(offset, registers)),
        ),
    )
}

pub(super) fn storage_load(
    shader: &Shader,
    sources: &[Source],
    mask: u8,
    registers: Registers,
) -> String {
    let resource = sources.last().unwrap();
    let storage = shader.program.storage_at(resource.register).unwrap();
    let binding = shader_storage_label(shader.stage, storage);
    let (address, offset) = storage_address(
        registers,
        sources[0],
        (sources.len() == 3).then(|| sources[1]),
    );
    let read = resource
        .swizzle
        .iter()
        .enumerate()
        .fold(0, |read, (i, &lane)| {
            if mask & (1 << i) != 0 {
                read | (1 << lane)
            } else {
                read
            }
        });
    let swizzle: String = resource.swizzle.into_iter().map(lane).collect();
    if let Storage::External(buffer) = storage
        && buffer.access == StorageAccess::ReadOnly
        && (shader.program.indexed_buffers | shader.program.indexed_textures) != 0
    {
        let slots = shader.program.indexed_buffers;
        if ((slots | shader.program.indexed_textures) >> 1) & (1u128 << buffer.slot) != 0 {
            return format!("cs_metadata{binding}({address}).{swizzle}");
        }
        if slots & (1u128 << buffer.slot) != 0 {
            let row = source_bits(sources[0], registers);
            let (physical, offset) = if buffer.kind == StorageKind::Raw {
                // Clamp before component routing so a .z selector cannot
                // read past the final word into a neighboring descriptor.
                // Keep the projected address in words across the 4 GiB
                // boundary. Only the guest's relative offset uses bytes.
                let word = format!("min({row}.w >> 2u, {row}.y)");
                let remaining = format!("{row}.y - {word}");
                (format!("{row}.x + {word}"), remaining)
            } else {
                // Homogeneous and structured rows use element indices. A
                // mixed typed row instead names a byte in the physical SRV.
                (
                    format!(
                        "select(0xffffffffu, {row}.x + {row}.w * max(1u, {row}.z & 31u), {row}.w < {row}.y)"
                    ),
                    offset,
                )
            };
            return format!(
                "select(vec4u(0u), cs_read{binding}({physical}, {offset}, {read}u, {row}.z), {row}.y != 0u).{swizzle}"
            );
        }
    }
    format!("cs_load{binding}({address}, {offset}, {read}u).{swizzle}")
}

pub(super) fn buffer_info(shader: &Shader, resource: Source) -> String {
    let storage = shader.program.storage_at(resource.register).unwrap();
    let label = shader_storage_label(shader.stage, storage);
    format!("{BITS}(cs_info{label}())")
}

pub(super) fn shader_storage_label(stage: Stage, storage: Storage) -> String {
    let prefix = match stage {
        Stage::Vertex => "v",
        Stage::Hull(_) => "h",
        Stage::Domain => "d",
        Stage::Geometry if matches!(storage, Storage::External(use_) if use_.access == StorageAccess::ReadWrite) => {
            "g"
        }
        _ => "",
    };
    format!("{prefix}{}", storage_label(storage))
}

pub(super) fn storage_label(storage: Storage) -> String {
    match storage {
        Storage::External(storage) => storage.binding().to_string(),
        Storage::Shared(storage) => format!("_g{}", storage.slot),
    }
}

pub(super) fn emit_storage(result: &mut String, storage: StorageUse) {
    emit_storage_buffer(result, storage, false, Stage::Compute, 0);
}

fn emit_storage_buffer(
    result: &mut String,
    storage: StorageUse,
    atomic: bool,
    stage: Stage,
    pixel_group: u32,
) {
    let binding = storage.binding();
    let (group, physical, index) = if stage == Stage::Pixel {
        (
            pixel_group,
            crate::shaders::dxbc::pixel_uav_binding(storage.slot),
            storage.slot,
        )
    } else {
        (0, binding, storage.bounds_index())
    };
    emit_buffer_at(
        result,
        storage,
        atomic,
        &shader_storage_label(stage, Storage::External(storage)),
        [group, physical, index],
        "cs_bounds",
    );
}

pub(super) fn emit_buffer_srvs(result: &mut String, stage: Stage, storage: &[StorageUse]) {
    if !storage.is_empty() {
        writeln!(
            result,
            "@group({EXTENDED_STAGE_SRV_GROUP}) @binding({STORAGE_BOUNDS_BINDING}) var<uniform> cs_bounds: array<{BITS}, {BUFFER_SRV_SLOTS}>;"
        )
        .unwrap();
        writeln!(result, "{EXTENDED_SRV_NATIVE}").unwrap();
        for &buffer in storage {
            emit_buffer_at(
                result,
                buffer,
                false,
                &shader_storage_label(stage, Storage::External(buffer)),
                [EXTENDED_STAGE_SRV_GROUP, buffer.binding(), buffer.slot],
                "cs_bounds",
            );
        }
        writeln!(result, "{EXTENDED_SRV_ALTERNATIVE}").unwrap();
        for paged in [false, true] {
            if paged {
                writeln!(result, "{EXTENDED_SRV_PAGED}").unwrap();
            }
            emit_read_only_arena(
                result,
                EXTENDED_STAGE_SRV_GROUP,
                super::super::EXTENDED_STAGE_SRV_ARENA,
                "dx_stage_srvs",
                paged,
            );
            for &buffer in storage {
                emit_access(
                    result,
                    &shader_storage_label(stage, Storage::External(buffer)),
                    ("dx_stage_srvs", paged),
                    &format!("cs_bounds[{}]", buffer.slot),
                    buffer.kind,
                    false,
                    false,
                );
            }
        }
        writeln!(result, "{EXTENDED_SRV_END}").unwrap();
    }
}

#[cfg(target_arch = "wasm32")]
pub(super) fn emit_resident_stage_srvs(
    result: &mut String,
    stage: Stage,
    storage: &[StorageUse],
    base: u32,
    mode: super::super::PixelBufferArena,
) {
    use super::super::PixelBufferArena;
    if storage.is_empty() {
        return;
    }
    let bounds_binding = base + BUFFER_SRV_SLOTS as u32;
    let bounds = format!("{}_srv_bounds", super::stage_prefix(stage));
    writeln!(result, "@group(0) @binding({bounds_binding}) var<uniform> {bounds}: array<{BITS}, {BUFFER_SRV_SLOTS}>;").unwrap();
    if mode == PixelBufferArena::Direct {
        for &buffer in storage {
            emit_buffer_at(
                result,
                buffer,
                false,
                &shader_storage_label(stage, Storage::External(buffer)),
                [0, base + buffer.slot, buffer.slot],
                &bounds,
            );
        }
    } else {
        let paged = mode == PixelBufferArena::Paged;
        let words = format!("{}_srv_words", super::stage_prefix(stage));
        emit_read_only_arena(result, 0, base, &words, paged);
        for &buffer in storage {
            emit_access(
                result,
                &shader_storage_label(stage, Storage::External(buffer)),
                (&words, paged),
                &format!("{bounds}[{}]", buffer.slot),
                buffer.kind,
                false,
                false,
            );
        }
    }
}

const EXTENDED_SRV_NATIVE: &str = "/* DXBC native stage buffers */";
const EXTENDED_SRV_ALTERNATIVE: &str = "/* DXBC packed stage buffers";
const EXTENDED_SRV_PAGED: &str = "DXBC paged stage buffer source";
const EXTENDED_SRV_END: &str = "DXBC packed stage buffers */";

#[cfg(target_arch = "wasm32")]
pub(crate) fn pack_stage_buffer_srvs(source: &str, paged: bool) -> String {
    let (head, buffers) = source.split_once(EXTENDED_SRV_NATIVE).expect("stage SRVs");
    let (_, packed) = buffers
        .split_once(EXTENDED_SRV_ALTERNATIVE)
        .expect("packed stage SRVs");
    let (packed, tail) = packed
        .split_once(EXTENDED_SRV_END)
        .expect("stage SRV terminator");
    let (buffer, texture) = packed
        .split_once(EXTENDED_SRV_PAGED)
        .expect("stage SRV pages");
    let selected = if paged { texture } else { buffer };
    format!("{head}{selected}{tail}")
}

pub(super) fn emit_raster_buffer_srvs(result: &mut String, shader: &Shader, group: u32) {
    emit_raster_buffer_srvs_for_stage(result, shader.stage, &shader.program.storage, group);
}

pub(super) fn emit_raster_buffer_srvs_for_stage(
    result: &mut String,
    shader_stage: Stage,
    storage: &[StorageUse],
    group: u32,
) {
    let stage = usize::from(shader_stage == Stage::Pixel);
    let bounds = if stage == 0 {
        "vs_srv_bounds"
    } else {
        "ps_srv_bounds"
    };
    let resources = storage
        .iter()
        .copied()
        .filter(|buffer| buffer.access == StorageAccess::ReadOnly);
    if resources.clone().next().is_none() {
        return;
    }
    let bounds_binding = crate::shaders::dxbc::raster_srv_binding(stage, BUFFER_SRV_SLOTS as u32);
    writeln!(result, "@group({group}) @binding({bounds_binding}) var<uniform> {bounds}: array<{BITS}, {BUFFER_SRV_SLOTS}>;").unwrap();
    for buffer in resources {
        let physical = crate::shaders::dxbc::raster_srv_binding(stage, buffer.slot);
        emit_buffer_at(
            result,
            buffer,
            false,
            &shader_storage_label(shader_stage, Storage::External(buffer)),
            [group, physical, buffer.slot],
            bounds,
        );
    }
}

pub(super) fn emit_capture_storage(
    result: &mut String,
    vertex: &Shader,
    packed_uavs: Option<&PackedUavs>,
) -> std::ops::Range<usize> {
    let range =
        emit_storage_bindings_with_atomics(result, vertex, 0, &atomic::uses(vertex), packed_uavs);
    if uses_counters(vertex) {
        emit_counter_bindings(result, 0, STORAGE_COUNTERS_BINDING, BUFFER_SRV_SLOTS as u32);
    }
    range
}

#[cfg(target_arch = "wasm32")]
pub(in crate::shaders::dxbc) fn emit_compute_buffer_arena(
    result: &mut String,
    stage: Stage,
    buffers: impl Iterator<Item = StorageUse>,
    paged: bool,
) {
    emit_capture_arena_srvs(result, stage, buffers, paged, "cs_bounds");
}

pub(super) fn emit_capture_arena_srvs(
    result: &mut String,
    stage: Stage,
    buffers: impl Iterator<Item = StorageUse>,
    paged: bool,
    bounds: &str,
) {
    emit_read_only_arena(
        result,
        0,
        super::super::CAPTURE_SRV_ARENA_BINDING,
        "cs_srv_arena",
        paged,
    );
    for buffer in buffers {
        emit_access(
            result,
            &shader_storage_label(stage, Storage::External(buffer)),
            ("cs_srv_arena", paged),
            &format!("{bounds}[{}]", buffer.slot),
            buffer.kind,
            false,
            false,
        );
    }
}

pub(super) fn emit_read_only_arena(
    result: &mut String,
    group: u32,
    binding: u32,
    name: &str,
    paged: bool,
) {
    if paged {
        let edge = super::super::BUFFER_SRV_PAGE_EDGE;
        let words = edge * edge;
        writeln!(
            result,
            "@group({group}) @binding({binding}) var {name}: texture_2d_array<u32>;
fn dx_arena_word_{name}(planes: texture_2d_array<u32>, word: u32) -> u32 {{
    let origin = vec2<i32>(i32(word % {edge}u), i32((word / {edge}u) % {edge}u));
    return textureLoad(planes, origin, i32(word / {words}u), 0).x;
}}
fn dx_arena_read_{name}(planes: texture_2d_array<u32>, bounds: vec4<u32>, word: u32) -> u32 {{
    if !/* DXBC tiled buffer reads */ false || (bounds.x & 0x80000000u) == 0u {{
        return dx_arena_word_{name}(planes, bounds.x + word);
    }}
    let logical = (bounds.z >> 8u) + word;
    let tile = dx_arena_word_{name}(planes, (bounds.x & 0x7fffffffu) + logical / 16384u);
    if tile == 0u {{ /* DXBC unmapped access */ return 0u; }}
    return dx_arena_word_{name}(planes, tile + logical % 16384u);
}}"
        )
        .unwrap();
    } else {
        writeln!(
            result,
            "@group({group}) @binding({binding}) var<storage, read> {name}: array<u32>;"
        )
        .unwrap();
    }
}

const PIXEL_ARENA_BEGIN: &str = "\n// Direct3D pixel buffer arena begin\n";
const PIXEL_ARENA_END: &str = "\n// Direct3D pixel buffer arena end\n";

pub(super) fn emit_pixel_buffer_arena(
    result: &mut String,
    shader: &Shader,
    group: u32,
    paged: bool,
) {
    result.push_str(PIXEL_ARENA_BEGIN);
    emit_pixel_arena(result, shader, group, paged, None, false);
    result.push_str(PIXEL_ARENA_END);
}

#[cfg(any(test, target_arch = "wasm32"))]
pub(in crate::shaders::dxbc) fn specialize_software_uav_arena(
    shader: &Shader,
    source: &str,
    packed: &PackedUavs,
    producers: &[&Shader],
) -> String {
    let (before, arena) = source
        .split_once(PIXEL_ARENA_BEGIN)
        .expect("packed pixel arena declaration");
    let (_, after) = arena
        .split_once(PIXEL_ARENA_END)
        .expect("packed pixel arena declaration end");
    let mut result = String::with_capacity(source.len());
    result.push_str(before);
    let producer_counters = producers.iter().any(|producer| uses_counters(producer));
    emit_pixel_arena(
        &mut result,
        shader,
        1,
        true,
        Some(packed),
        producer_counters,
    );
    emit_producer_uavs(&mut result, producers, packed, "cs_bounds");
    result.push_str(after);
    result
}

/// Expanded geometry and tessellation use a fourth bind group for writes.
/// The other groups hold stage scratch, shader resources and sampled views.
#[cfg(any(test, target_arch = "wasm32"))]
pub(crate) fn emit_expanded_uavs(result: &mut String, producers: &[&Shader], packed: &PackedUavs) {
    use crate::shaders::dxbc::EXTENDED_STAGE_UAV_GROUP as GROUP;
    writeln!(result, "@group({GROUP}) @binding({STORAGE_BOUNDS_BINDING}) var<uniform> dx_stage_bounds: array<{BITS}, {COMPUTE_BOUNDS_COUNT}>;").unwrap();
    for bank in 0..packed.count {
        writeln!(result, "@group({GROUP}) @binding({bank}) var<storage, read_write> ps_uav_bank{bank}: array<atomic<u32>>;").unwrap();
    }
    if producers.iter().any(|shader| uses_counters(shader)) {
        writeln!(result, "@group({GROUP}) @binding({STORAGE_COUNTERS_BINDING}) var<storage, read_write> cs_counters: array<atomic<u32>, {UAV_SLOTS}>;").unwrap();
        emit_counter_access(
            result,
            "cs_counters",
            BUFFER_SRV_SLOTS as u32,
            "dx_stage_bounds",
        );
    }
    emit_producer_uavs(result, producers, packed, "dx_stage_bounds");
}

#[cfg(any(test, target_arch = "wasm32"))]
fn emit_producer_uavs(
    result: &mut String,
    producers: &[&Shader],
    packed: &PackedUavs,
    bounds_name: &str,
) {
    let mut stage_uavs =
        std::collections::BTreeMap::<_, (_, bool, std::collections::BTreeSet<_>)>::new();
    for producer in producers {
        let atomics = atomic::uses(producer);
        for storage in producer.buffer_uavs() {
            let label = shader_storage_label(producer.stage, Storage::External(storage));
            let (_, data, operations) = stage_uavs
                .entry(label)
                .or_insert_with(|| (storage, false, Default::default()));
            *data |= producer.buffer_uav_data_mask() & (1 << storage.slot) != 0;
            if let Some(used) = atomics.get(&Some(storage.binding())) {
                operations.extend(used.iter().copied());
            }
        }
    }
    for (label, (storage, data, operations)) in stage_uavs {
        let bounds = format!("{bounds_name}[{}]", storage.bounds_index());
        if data {
            let buffer = format!("ps_uav_bank{}", packed.banks[storage.slot as usize]);
            let resolver = emit_packed_access(
                result,
                &label,
                &buffer,
                &bounds,
                storage.kind,
                packed.tiled_banks_for(storage.slot),
            );
            atomic::emit_resolved(result, &label, &buffer, resolver.as_ref(), operations);
        } else {
            emit_buffer_info(result, &label, &bounds, storage.kind);
        }
    }
}

fn emit_pixel_arena(
    result: &mut String,
    shader: &Shader,
    group: u32,
    paged: bool,
    packed: Option<&PackedUavs>,
    producer_counters: bool,
) {
    use crate::shaders::dxbc::{
        PIXEL_BUFFER_PAGES_BINDING, PIXEL_UAV_ARENA_BASE, PIXEL_UAV_BINDING_BASE,
        PIXEL_UAV_BOUNDS_BINDING, PIXEL_UAV_COUNTERS_BINDING,
    };

    if paged
        && shader
            .program
            .storage
            .iter()
            .any(|usage| usage.access == StorageAccess::ReadOnly)
    {
        emit_read_only_arena(
            result,
            group,
            PIXEL_BUFFER_PAGES_BINDING,
            "ps_srv_pages",
            true,
        );
    }
    if let Some(packed) = packed {
        for bank in 0..u32::from(packed.count) {
            let binding = PIXEL_UAV_ARENA_BASE + bank;
            writeln!(result, "@group({group}) @binding({binding}) var<storage, read_write> ps_uav_bank{bank}: array<atomic<u32>>;").unwrap();
        }
    } else if !paged
        || shader
            .program
            .storage
            .iter()
            .any(|usage| usage.access == StorageAccess::ReadWrite)
    {
        writeln!(result, "@group({group}) @binding({PIXEL_UAV_BINDING_BASE}) var<storage, read_write> cs_arena: array<atomic<u32>>;").unwrap();
    }
    writeln!(
        result,
        "@group({group}) @binding({PIXEL_UAV_BOUNDS_BINDING}) var<uniform> cs_bounds: array<{BITS}, {}>;",
        BUFFER_SRV_SLOTS + UAV_SLOTS
    ).unwrap();
    let atomics = atomic::uses(shader);
    for &storage in &shader.program.storage {
        let binding = storage.binding();
        let index = storage.bounds_index();
        let label = binding.to_string();
        let writable = storage.access == StorageAccess::ReadWrite;
        let bounds = format!("cs_bounds[{index}]");
        if packed.is_some() && writable && shader.buffer_uav_data_mask() & (1 << storage.slot) == 0
        {
            emit_buffer_info(result, &label, &bounds, storage.kind);
            continue;
        }
        let read_pages = paged && !writable;
        let carrier = if read_pages {
            std::borrow::Cow::Borrowed("ps_srv_pages")
        } else if let Some(packed) = packed {
            std::borrow::Cow::Owned(format!(
                "ps_uav_bank{}",
                packed.banks[storage.slot as usize]
            ))
        } else {
            std::borrow::Cow::Borrowed("cs_arena")
        };
        let resolver = if writable && let Some(packed) = packed {
            emit_packed_access(
                result,
                &label,
                &carrier,
                &bounds,
                storage.kind,
                packed.tiled_banks_for(storage.slot),
            )
        } else {
            emit_access(
                result,
                &label,
                (&carrier, read_pages),
                &bounds,
                storage.kind,
                writable,
                !read_pages,
            );
            None
        };
        if let Some(operations) = atomics.get(&Some(binding)) {
            atomic::emit_resolved(
                result,
                &label,
                &carrier,
                resolver.as_ref(),
                operations.iter().copied(),
            );
        }
    }
    if producer_counters || uses_counters(shader) {
        if packed.is_some() {
            emit_counter_bindings(
                result,
                group,
                PIXEL_UAV_COUNTERS_BINDING,
                BUFFER_SRV_SLOTS as u32,
            );
        } else {
            emit_counter_access(result, "cs_arena", BUFFER_SRV_SLOTS as u32, "cs_bounds");
        }
    }
}

fn emit_buffer_at(
    result: &mut String,
    storage: StorageUse,
    atomic: bool,
    binding: &str,
    [group, physical, index]: [u32; 3],
    bounds: &str,
) {
    let access = if storage.access == StorageAccess::ReadOnly {
        "read"
    } else {
        "read_write"
    };
    // Different typed views of this declaration may update separate texels in one word.
    let atomic = atomic
        || (storage.access == StorageAccess::ReadWrite
            && matches!(storage.kind, StorageKind::Typed { .. }));
    let word = if atomic { "atomic<u32>" } else { "u32" };
    writeln!(
        result,
        "@group({group}) @binding({physical}) var<storage, {access}> cs_buffer{binding}: array<{word}>;"
    )
    .unwrap();
    emit_access(
        result,
        binding,
        (&format!("cs_buffer{binding}"), false),
        &format!("{bounds}[{index}]"),
        storage.kind,
        storage.access == StorageAccess::ReadWrite,
        atomic,
    );
}

fn emit_buffer_info(result: &mut String, binding: &str, bounds: &str, kind: StorageKind) {
    let count = match kind {
        StorageKind::Raw | StorageKind::Feedback { .. } => "range.y * 4u".into(),
        StorageKind::Structured { stride } => format!("range.y / {}u", stride / 4),
        StorageKind::Typed { .. } => "range.y / max(1u, range.w & 31u)".into(),
    };
    writeln!(
        result,
        "fn cs_info{binding}() -> u32 {{ let range = {bounds}; return {count}; }}"
    )
    .unwrap();
}

fn emit_access(
    result: &mut String,
    binding: &str,
    (buffer, paged): (&str, bool),
    bounds: &str,
    kind: StorageKind,
    writable: bool,
    atomic: bool,
) {
    emit_access_layout(
        result,
        binding,
        (buffer, paged, None),
        bounds,
        kind,
        writable,
        atomic,
    );
}

struct TiledBanks {
    resolve: String,
    count: u8,
}

impl TiledBanks {
    fn buffers(&self, first: &str) -> impl Iterator<Item = (u8, String)> {
        let prefix = first
            .strip_suffix('0')
            .expect("the directory resides in bank zero");
        (0..self.count).map(move |bank| (bank, format!("{prefix}{bank}")))
    }

    fn dispatch(&self, first: &str, operation: impl Fn(u8, &str) -> String) -> String {
        if self.count == 1 {
            return format!("if physical.x != 0u {{ {} }}", operation(0, first));
        }
        let mut result = String::from("switch physical.x {\n");
        for (bank, name) in self.buffers(first) {
            writeln!(
                result,
                "case {}u: {{ {} }}",
                bank + 1,
                operation(bank, &name)
            )
            .unwrap();
        }
        result.push_str("default: {}\n}");
        result
    }
}

fn emit_packed_access(
    result: &mut String,
    binding: &str,
    buffer: &str,
    bounds: &str,
    kind: StorageKind,
    tiled: u8,
) -> Option<TiledBanks> {
    let resolver = (tiled != 0).then(|| TiledBanks {
        resolve: format!("cs_tile_word{binding}"),
        count: tiled,
    });
    if let Some(banks) = &resolver {
        let resolve = &banks.resolve;
        let page_words = crate::graphics::tiled::TILE_BYTES / 4;
        let load = banks.dispatch(buffer, |_, name| {
            format!("return atomicLoad(&{name}[physical.y]);")
        });
        let store = banks.dispatch(buffer, |_, name| {
            format!("atomicStore(&{name}[physical.y], value);")
        });
        writeln!(
            result,
            "fn {resolve}(word: u32) -> vec2u {{
    let table = {bounds}.x;
    let logical = atomicLoad(&{buffer}[table]) + word;
    let page = table + 1u + 2u * (logical / {page_words}u);
    return vec2u(atomicLoad(&{buffer}[page]), atomicLoad(&{buffer}[page + 1u]) + logical % {page_words}u);
}}
fn cs_tile_load{binding}(word: u32) -> u32 {{
    let physical = {resolve}(word);
    {load}
    /* DXBC unmapped access */
    return 0u;
}}
fn cs_tile_store{binding}(word: u32, value: u32) {{
    let physical = {resolve}(word);
    {store}
}}"
        ).unwrap();
    }
    emit_access_layout(
        result,
        binding,
        (buffer, false, resolver.as_ref()),
        bounds,
        kind,
        true,
        true,
    );
    resolver
}

fn emit_access_layout(
    result: &mut String,
    binding: &str,
    (buffer, paged, resolver): (&str, bool, Option<&TiledBanks>),
    bounds: &str,
    kind: StorageKind,
    writable: bool,
    atomic: bool,
) {
    if let StorageKind::Feedback { min_mip, .. } = kind {
        result.push_str(
            &include_str!("sampler_feedback.wgsl")
                .replace("LABEL", binding)
                .replace("BOUNDS", bounds)
                .replace("MIN_MIP", if min_mip { "true" } else { "false" }),
        );
    }
    emit_buffer_info(result, binding, bounds, kind);
    writeln!(result, "fn cs_range{binding}(address: u32, offset: u32) -> vec2<u32> {{\n    let bounds = {bounds};").unwrap();
    let base = if paged || resolver.is_some() {
        ""
    } else {
        "bounds.x + "
    };
    let lanes = if paged { "bounds.z & 255u" } else { "bounds.z" };
    match kind {
        StorageKind::Raw | StorageKind::Feedback { .. } => write!(
            result,
            "    let word = {};
    if word >= bounds.y {{ return vec2<u32>(0u); }}
    return vec2<u32>({base}word, bounds.y - word);
}}\n",
            if kind == StorageKind::Raw && !writable {
                "address"
            } else {
                "address >> 2u"
            }
        )
        .unwrap(),
        StorageKind::Typed { .. } => {
            let base = if paged || resolver.is_some() {
                ""
            } else {
                "bounds.x * 4u + "
            };
            writeln!(
                result,
                "    let stride = bounds.w & 31u;
    if stride == 0u || address >= bounds.y / stride {{ return vec2<u32>(0u); }}
    return vec2<u32>({base}((bounds.w >> 5u) & 3u) + address * stride, {lanes});
}}"
            )
            .unwrap();
        }
        StorageKind::Structured { stride } => {
            let stride = stride / 4;
            writeln!(
                result,
                "    let word = offset >> 2u;
    if address >= bounds.y / {stride}u || word >= {stride}u {{ return vec2<u32>(0u); }}
    return vec2<u32>({base}address * {stride}u + word, {stride}u - word);
}}"
            )
            .unwrap();
        }
    }
    // A linked table can reuse the ordinary per-view decoder. Only a mixed
    // table needs a third metadata word, supplying channels in bits 13..15.
    let views = !writable;
    let layout = if views {
        "view".to_owned()
    } else {
        format!("{bounds}.w")
    };
    let zero = match kind {
        StorageKind::Typed { component, .. } => {
            let alpha = if component == TextureComponent::Float {
                "0x3f800000u"
            } else {
                "1u"
            };
            let channels = if views {
                "channels".to_owned()
            } else if paged {
                format!("({bounds}.z & 255u)")
            } else {
                format!("{bounds}.z")
            };
            format!("{BITS}(0u, 0u, 0u, select(0u, {alpha}, {channels} > 0u && {channels} < 4u))")
        }
        _ => format!("{BITS}(0u)"),
    };
    let item = format!("{buffer}[span.x + lane]");
    let read = if paged {
        format!("dx_arena_read_{buffer}({buffer}, {bounds}, span.x + lane)")
    } else if resolver.is_some() {
        format!("cs_tile_load{binding}(span.x + lane)")
    } else if atomic {
        format!("atomicLoad(&{item})")
    } else {
        item.clone()
    };
    let load = match kind {
        StorageKind::Typed { component, .. } => {
            let item = format!("{buffer}[byte_index >> 2u]");
            let word = if paged {
                format!("dx_arena_read_{buffer}({buffer}, {bounds}, byte_index >> 2u)")
            } else if resolver.is_some() {
                format!("cs_tile_load{binding}(byte_index >> 2u)")
            } else if atomic {
                format!("atomicLoad(&{item})")
            } else {
                item
            };
            let expand = match component {
                TextureComponent::Float => "dx_buffer_float(word, bits.x, bits.y, encoding)",
                TextureComponent::Sint => {
                    "bitcast<u32>(extractBits(bitcast<i32>(word), bits.x, bits.y))"
                }
                TextureComponent::Uint => "extractBits(word, bits.x, bits.y)",
            };
            format!(
                "let lane_bytes = ({layout} >> 7u) & 7u;
        let encoding = ({layout} >> 10u) & 7u;
        let byte_index = span.x + dx_buffer_lane(lane, encoding) * lane_bytes;
        let word = {word};
        if lane_bytes == 4u {{
            value[output] = word;
        }} else {{
            let bits = select(vec2u((byte_index & 3u) * 8u, lane_bytes * 8u), dx_buffer_packed_bits(lane, encoding), lane_bytes == 0u);
            value[output] = {expand};
        }}"
            )
        }
        _ => format!("value[output] = {read};"),
    };
    // The operand mask selects result lanes. Resolve the view selector before
    // issuing a load: a read of just .x may access .z or a forced constant.
    let (limit, select_channel) = if writable {
        ("min(4u, span.y)", "let lane = output;".to_owned())
    } else {
        let one = if matches!(
            kind,
            StorageKind::Typed {
                component: TextureComponent::Float,
                ..
            }
        ) {
            "0x3f800000u"
        } else {
            "1u"
        };
        (
            "4u",
            format!(
                "let mapping = ({layout} >> 16u) ^ 0x1688u;
        let lane = (mapping >> (3u * output)) & 7u;
        if lane >= span.y || lane >= 4u {{
            value[output] = select(defaults[lane & 3u], select(0u, {one}, lane == 5u), lane >= 4u);
            continue;
        }}"
            ),
        )
    };
    if !writable && kind == (StorageKind::Structured { stride: 8 }) {
        // Structured rows store two words. Typed metadata counts bytes:
        // R = layer, RG = layer + clamp, RGB = two words + layout or clamp.
        let word = |offset| {
            let index = format!("{base}first + {offset}u");
            if paged {
                format!("dx_arena_read_{buffer}({buffer}, {bounds}, {index})")
            } else if atomic {
                format!("atomicLoad(&{buffer}[{index}])")
            } else {
                format!("{buffer}[{index}]")
            }
        };
        writeln!(
            result,
            "fn cs_metadata{binding}(index: u32) -> vec4u {{
    let bounds = {bounds};
    let stride = bounds.w & 31u;
    if index >= bounds.y / select(2u, stride, stride != 0u) {{ return vec4u(0u); }}
    let first = index * select(2u, stride / 4u, stride != 0u);
    let x = {};
    if stride == 4u {{ return vec4u(x, 0u, 0u, 0u); }}
    let y = {};
    if stride == 8u {{ return vec4u(x, 0u, y, 0u); }}
    var extra = 0u;
    if stride == 12u {{ extra = {}; }}
    return vec4u(x, y, extra, 0u);
}}",
            word(0),
            word(1),
            word(2)
        )
        .unwrap();
    }
    writeln!(
        result,
        "fn cs_load{binding}(address: u32, offset: u32, mask: u32) -> {BITS} {{"
    )
    .unwrap();
    if views {
        // Ordinary calls always pass a literal zero and fold to the native
        // view. The physical byte bounds also guard all indexed accesses.
        // Raw loads have no byte-offset operand. Use that argument for
        // the number of words left in the selected descriptor.
        let (ordinary_address, ordinary_offset) = if kind == StorageKind::Raw {
            ("address >> 2u", "4u")
        } else {
            ("address", "offset")
        };
        writeln!(
            result,
            "    return cs_read{binding}({ordinary_address}, {ordinary_offset}, mask, 0u);
}}
fn cs_read{binding}(address: u32, offset: u32, mask: u32, descriptor: u32) -> {BITS} {{
    let view = select({bounds}.w, descriptor, descriptor != 0u);"
        )
        .unwrap();
        if kind == StorageKind::Raw {
            writeln!(
                result,
                "    let physical = cs_range{binding}(address, 0u);
    let span = vec2u(physical.x, min(offset, physical.y));"
            )
            .unwrap();
        } else if matches!(kind, StorageKind::Typed { .. }) {
            writeln!(result,"    let channels = select({bounds}.z & 255u, (descriptor >> 13u) & 7u, descriptor != 0u);
    let physical = cs_range{binding}(address, offset);
    let span = vec2u(physical.x, select(0u, channels, physical.y != 0u));").unwrap();
        }
    }
    if !views || matches!(kind, StorageKind::Structured { .. }) {
        writeln!(result, "    let span = cs_range{binding}(address, offset);").unwrap();
    }
    writeln!(
        result,
        "    let defaults = {zero};
    var value = defaults;
    for (var output = 0u; output < {limit}; output++) {{
        if ((1u << output) & mask) == 0u {{ continue; }}
        {select_channel}
        {load}
    }}
    return value;
}}"
    )
    .unwrap();
    if let StorageKind::Typed { component, .. } = kind
        && writable
    {
        emit_typed_store(result, binding, buffer, bounds, component, resolver);
    } else if writable {
        let write = if resolver.is_some() {
            format!("cs_tile_store{binding}(span.x + lane, value[lane]);")
        } else if atomic {
            format!("atomicStore(&{item}, value[lane]);")
        } else {
            format!("{item} = value[lane];")
        };
        writeln!(
            result,
            "fn cs_store{binding}(address: u32, offset: u32, value: {BITS}, count: u32) {{
    let span = cs_range{binding}(address, offset);
    for (var lane = 0u; lane < min(count, span.y); lane++) {{
        {write}
    }}
}}"
        )
        .unwrap();
    }
}

fn emit_typed_store(
    result: &mut String,
    binding: &str,
    buffer: &str,
    bounds: &str,
    component: TextureComponent,
    resolver: Option<&TiledBanks>,
) {
    let convert = match component {
        TextureComponent::Float => "dx_buffer_store_float(value[lane], width, encoding)",
        TextureComponent::Sint => "dx_buffer_texel_encode_sint(value[lane], width)",
        TextureComponent::Uint => "min(value[lane], mask)",
    };
    let name = format!("cs_write_word{binding}");
    let full = if let Some(tiled) = resolver {
        for (bank, name_buffer) in tiled.buffers(buffer) {
            emit_masked_store(result, &format!("{name}_bank{bank}"), &name_buffer);
        }
        let replace = tiled.dispatch(buffer, |bank, _| {
            format!("{name}_bank{bank}(physical.y, bits, mask);")
        });
        writeln!(result, "fn {name}(word: u32, bits: u32, mask: u32) {{\n    let physical = {}(word);\n    {replace}\n}}", tiled.resolve).unwrap();
        format!("cs_tile_store{binding}(word + lane, value[lane]);")
    } else {
        emit_masked_store(result, &name, buffer);
        format!("atomicStore(&{buffer}[word + lane], value[lane]);")
    };
    write!(
        result,
        "
fn cs_store{binding}(address: u32, offset: u32, value: {BITS}, count: u32) {{
    let span = cs_range{binding}(address, offset);
    let lanes = min(count, span.y);
    let lane_bytes = ({bounds}.w >> 7u) & 7u;
    var word = span.x >> 2u;
    if lane_bytes == 4u {{
        for (var lane = 0u; lane < lanes; lane++) {{
            {full}
        }}
        return;
    }}
    let encoding = {bounds}.w >> 10u;
    var word_bits = 0u;
    var word_mask = 0u;
    for (var lane = 0u; lane < lanes; lane++) {{
        let byte_index = span.x + lane * lane_bytes;
        let next_word = byte_index >> 2u;
        if next_word != word {{
            cs_write_word{binding}(word, word_bits, word_mask);
            word = next_word;
            word_bits = 0u;
            word_mask = 0u;
        }}
        let channel = select(vec2u((byte_index & 3u) * 8u, lane_bytes * 8u), dx_buffer_packed_bits(lane, encoding), lane_bytes == 0u);
        let width = channel.y;
        let mask = dx_buffer_texel_width_mask(width);
        word_mask |= mask << channel.x;
        word_bits |= ({convert} & mask) << channel.x;
    }}
    cs_write_word{binding}(word, word_bits, word_mask);
}}
"
    )
    .unwrap();
}

fn emit_masked_store(result: &mut String, name: &str, buffer: &str) {
    write!(
        result,
        "
fn {name}(word: u32, bits: u32, mask: u32) {{
    if mask == 0u {{ return; }}
    let cell = &{buffer}[word];
    if mask == 0xffffffffu {{
        atomicStore(cell, bits);
        return;
    }}
    var previous = atomicLoad(cell);
    loop {{
        let update = atomicCompareExchangeWeak(cell, previous, (previous & ~mask) | bits);
        if update.exchanged {{ break; }}
        previous = update.old_value;
    }}
}}

"
    )
    .unwrap();
}

pub(super) fn emit_storage_bindings(result: &mut String, shader: &Shader, pixel_group: u32) {
    if shader
        .program
        .storage
        .iter()
        .any(|usage| usage.access == StorageAccess::ReadWrite)
    {
        emit_storage_bindings_with_atomics(
            result,
            shader,
            pixel_group,
            &atomic::uses(shader),
            None,
        );
        if uses_counters(shader) {
            emit_counter_bindings(
                result,
                pixel_group,
                crate::shaders::dxbc::PIXEL_UAV_COUNTERS_BINDING,
                0,
            );
        }
    }
}

fn emit_storage_bindings_with_atomics(
    result: &mut String,
    shader: &Shader,
    pixel_group: u32,
    atomics: &atomic::Uses,
    packed_uavs: Option<&PackedUavs>,
) -> std::ops::Range<usize> {
    let program = &shader.program;
    let mut srv_source_start = None;
    if !program.storage.is_empty() || shader.stage == Stage::Vertex {
        let (group, binding, slots) = if shader.stage == Stage::Pixel {
            (
                pixel_group,
                crate::shaders::dxbc::PIXEL_UAV_BOUNDS_BINDING,
                UAV_SLOTS,
            )
        } else {
            (0, STORAGE_BOUNDS_BINDING, COMPUTE_BOUNDS_COUNT)
        };
        writeln!(
            result,
            "@group({group}) @binding({binding}) var<uniform> cs_bounds: array<{BITS}, {slots}>;"
        )
        .unwrap();
        if let Some(packed) = packed_uavs {
            for bank in 0..u32::from(packed.count) {
                let binding = COMPUTE_UAV_ARENA_BASE + bank;
                writeln!(result, "@group(0) @binding({binding}) var<storage, read_write> cs_uav_arena{bank}: array<atomic<u32>>;").unwrap();
            }
        }
        let (writable, readable) = (
            program
                .storage
                .iter()
                .filter(|entry| entry.access == StorageAccess::ReadWrite),
            program
                .storage
                .iter()
                .filter(|entry| entry.access == StorageAccess::ReadOnly),
        );
        // The packed source replaces only the contiguous read-only declarations.
        for &storage in writable.chain(readable) {
            if storage.access == StorageAccess::ReadOnly {
                if shader.stage == Stage::Pixel {
                    continue;
                }
                srv_source_start.get_or_insert(result.len());
            }
            let binding = storage.binding();
            let label = shader_storage_label(shader.stage, Storage::External(storage));
            let operations = atomics.get(&Some(binding));
            let (data, resolver) = if let Some(packed) =
                packed_uavs.filter(|_| storage.access == StorageAccess::ReadWrite)
            {
                let bank = packed.banks[storage.slot as usize];
                let data = format!("cs_uav_arena{bank}");
                let resolver = emit_packed_access(
                    result,
                    &label,
                    &data,
                    &format!("cs_bounds[{}]", storage.bounds_index()),
                    storage.kind,
                    packed.tiled_banks_for(storage.slot),
                );
                (data, resolver)
            } else {
                emit_storage_buffer(
                    result,
                    storage,
                    operations.is_some(),
                    shader.stage,
                    pixel_group,
                );
                (format!("cs_buffer{label}"), None)
            };
            if let Some(operations) = operations {
                atomic::emit_resolved(
                    result,
                    &label,
                    &data,
                    resolver.as_ref(),
                    operations.iter().copied(),
                );
            }
        }
    }
    srv_source_start.unwrap_or(result.len())..result.len()
}

fn uses_counters(shader: &Shader) -> bool {
    shader
        .program
        .counters
        .iter()
        .any(|counter| counter.increment.is_some())
}

fn emit_counter_bindings(result: &mut String, group: u32, binding: u32, bounds_index: u32) {
    writeln!(
        result,
        "@group({group}) @binding({binding}) var<storage, read_write> cs_counters: array<atomic<u32>, {UAV_SLOTS}>;"
    )
    .unwrap();
    emit_counter_access(result, "cs_counters", bounds_index, "cs_bounds");
}

fn emit_counter_access(result: &mut String, data: &str, bounds_index: u32, bounds: &str) {
    writeln!(
        result,
        "fn cs_increment(slot: u32) -> u32 {{
    if {bounds}[{bounds_index}u + slot].y == 0u {{ return 0u; }}
    return atomicAdd(&{data}[slot], 1u);
}}
fn cs_decrement(slot: u32) -> u32 {{
    if {bounds}[{bounds_index}u + slot].y == 0u {{ return 0u; }}
    return atomicSub(&{data}[slot], 1u) - 1u;
}}"
    )
    .unwrap();
}

fn emit_shared(result: &mut String, shader: &Shader, atomics: &atomic::Uses, ordered_images: bool) {
    let program = &shader.program;
    if program.shared_memory.is_empty() {
        return;
    }
    let operations = atomics.get(&None);
    let atomic_words =
        operations.is_some() || fence_schedule::borrows_shared(program, ordered_images);
    let word = if atomic_words { "atomic<u32>" } else { "u32" };
    writeln!(
        result,
        "var<workgroup> cs_shared: array<{word}, {}>;",
        program.shared_words
    )
    .unwrap();
    for &shared in program.shared_memory.values() {
        let binding = storage_label(Storage::Shared(shared));
        let bounds = format!("vec2<u32>({}u, {}u)", shared.base, shared.words);
        emit_access(
            result,
            &binding,
            ("cs_shared", false),
            &bounds,
            shared.kind,
            true,
            atomic_words,
        );
    }
    if let Some(operations) = operations {
        atomic::emit(result, "_shared", "cs_shared", operations.iter().copied());
    }
}

pub(in crate::shaders::dxbc) fn emit_compute(
    shader: &Shader,
    ordered_images: bool,
    packed_uavs: Option<&PackedUavs>,
    dispatch_stream: Option<[u32; 2]>,
) -> (
    String,
    std::ops::Range<usize>,
    Option<std::ops::Range<usize>>,
) {
    let program = &shader.program;
    let atomics = atomic::uses(shader);
    let mut result = String::new();
    emit_constants(&mut result, shader);
    super::textures::emit(&mut result, &[shader], shader.uses_texture_load());
    let srv_source =
        emit_storage_bindings_with_atomics(&mut result, shader, 0, &atomics, packed_uavs);
    if uses_counters(shader) {
        emit_counter_bindings(&mut result, 0, STORAGE_COUNTERS_BINDING, 128);
    }
    emit_shared(&mut result, shader, &atomics, ordered_images);
    let scratch = fence_schedule::scratch_words(program, ordered_images);
    if scratch != 0 {
        writeln!(
            result,
            "var<workgroup> cs_fence_schedule: array<atomic<u32>, {scratch}>;"
        )
        .unwrap();
    }
    if !ordered_images && !program.uniform_controls.is_empty() {
        emit_uniform_control(
            &mut result,
            program.separate_control_word(),
            atomics.contains_key(&None),
        );
    }
    emit_numeric_helpers(&mut result, &[shader]);
    let [x, y, z] = program.workgroup_size.unwrap();
    if let Some([records, count]) = dispatch_stream {
        result.push_str(ORDERED_COMPUTE_GROUP);
        emit_compute_body(&mut result, shader);
        result.push_str("}\n");
        writeln!(result,
        "var<workgroup> cs_stream_record: vec4u;
@compute @workgroup_size({x}, {y}, {z})
fn compute_main(@builtin(local_invocation_id) local: vec3u, @builtin(local_invocation_index) index: u32) {{
    if index == 0u {{
        cs_stream_record.x = min(cs_info{records}(), cs_load{count}(0u, 0u, 1u).x);
    }}
    let record_count = workgroupUniformLoad(&cs_stream_record).x;
    for (var record = 0u; record < record_count; record++) {{
        if index == 0u {{ cs_stream_record = cs_load{records}(record, /* stream action */0u, 7u); }}
        let dims = workgroupUniformLoad(&cs_stream_record).xyz;
        if any(dims == vec3u(0u)) || any(dims > vec3u(65535u)) {{ continue; }}
        /* stream roots */
        var group = vec3u(0u);
        let end = vec3u(0u, 0u, dims.z);"
        ).unwrap();
        emit_group_loop(&mut result, [x, y, z], true, false);
        result.push_str("}\n}\n");
        return (result, srv_source, None);
    }
    if ordered_images || program.needs_coherent_groups() {
        result.push_str(ORDERED_COMPUTE_GROUP);
        if ordered_images {
            fence_schedule::emit(&mut result, shader, true);
        } else {
            emit_compute_body(&mut result, shader);
        }
        result.push_str("}\n");
        emit_ordered_compute_entry(
            &mut result,
            [x, y, z],
            !program.shared_memory.is_empty(),
            ordered_images || program.has_storage_textures(),
        );
        return (result, srv_source, None);
    }
    let entry_start = result.len();
    writeln!(
        result,
        "@compute @workgroup_size({x}, {y}, {z})\nfn compute_main("
    )
    .unwrap();
    for builtin in ComputeInput::ALL {
        if program.compute_inputs[builtin as usize] != 0
            || builtin == ComputeInput::Index
                && (program.schedule_fences || !program.uniform_controls.is_empty())
        {
            let (attribute, variable, ty) = input(builtin);
            writeln!(result, "@builtin({attribute}) {variable}: {ty},").unwrap();
        }
    }
    result.push_str(") {\n");
    let entry = entry_start..result.len();
    emit_compute_body(&mut result, shader);
    result.push_str("}\n");
    (result, srv_source, Some(entry))
}

fn emit_compute_body(result: &mut String, shader: &Shader) {
    if shader.program.schedule_fences {
        fence_schedule::emit(result, shader, false);
    } else {
        emit_program(result, shader);
    }
}

fn emit_uniform_control(result: &mut String, separate: bool, atomic: bool) {
    if separate {
        result.push_str(
            "var<workgroup> cs_fence_control: u32;
fn cs_control(value: u32, index: u32) -> u32 {
    if index == 0u { cs_fence_control = value; }
    let selected = workgroupUniformLoad(&cs_fence_control);
    workgroupBarrier();
    return selected;
}\n",
        );
        return;
    }
    // Borrow an initialized workgroup word for this collective without increasing TGSM usage.
    let load = if atomic {
        "atomicLoad(&cs_shared[0])"
    } else {
        "cs_shared[0]"
    };
    let store = if atomic {
        "atomicStore(&cs_shared[0], value);"
    } else {
        "cs_shared[0] = value;"
    };
    let restore = if atomic {
        "atomicStore(&cs_shared[0], saved);"
    } else {
        "cs_shared[0] = saved;"
    };
    writeln!(
        result,
        "fn cs_control(value: u32, index: u32) -> u32 {{
    var saved = 0u;
    workgroupBarrier();
    if index == 0u {{
        saved = {load};
        {store}
    }}
    let selected = workgroupUniformLoad(&cs_shared[0]);
    if index == 0u {{ {restore} }}
    workgroupBarrier();
    return selected;
}}"
    )
    .unwrap();
}

pub(in crate::shaders::dxbc) const ORDERED_COMPUTE_GROUP: &str = "fn cs_guest_group(cs_dispatch: vec3<u32>, cs_group: vec3<u32>, cs_local: vec3<u32>, cs_index: u32) {\n";

#[cfg(target_arch = "wasm32")]
pub(in crate::shaders::dxbc) fn ordered_compute_storage_bytes(shader: &Shader) -> u32 {
    (shader.program.shared_words + fence_schedule::scratch_words(&shader.program, true)) * 4
}

pub(in crate::shaders::dxbc) fn emit_ordered_compute_entry(
    result: &mut String,
    [x, y, z]: [u32; 3],
    shared_memory: bool,
    storage_textures: bool,
) {
    use crate::shaders::dxbc::COHERENT_GROUPS_BINDING;
    writeln!(
        result,
        "struct ComputeGroupRange {{ dims: vec4<u32>, first: vec4<u32>, end: vec4<u32> }}
@group(0) @binding({COHERENT_GROUPS_BINDING}) var<uniform> cs_group_range: ComputeGroupRange;
@compute @workgroup_size({x}, {y}, {z})
fn compute_main(@builtin(local_invocation_id) local: vec3<u32>, @builtin(local_invocation_index) index: u32) {{
    let dims = cs_group_range.dims.xyz;
    if any(dims == vec3u(0u)) {{ return; }}
    var group = cs_group_range.first.xyz;
    let end = select(vec3u(0u, 0u, dims.z), cs_group_range.end.xyz, cs_group_range.end.w != 0u);"
    ).unwrap();
    emit_group_loop(result, [x, y, z], shared_memory, storage_textures);
    result.push_str("}\n");
}

fn emit_group_loop(
    result: &mut String,
    [x, y, z]: [u32; 3],
    shared_memory: bool,
    storage_textures: bool,
) {
    writeln!(
        result,
        "    while any(group != end) {{
        cs_guest_group(group * vec3<u32>({x}u, {y}u, {z}u) + local, group, local, index);
        storageBarrier();"
    )
    .unwrap();
    if shared_memory {
        result.push_str("workgroupBarrier();\n");
    }
    if storage_textures {
        result.push_str("textureBarrier();\n");
    }
    result.push_str(
        "        group.x += 1u;
        if group.x == dims.x {
            group.x = 0u;
            group.y += 1u;
            if group.y == dims.y {
                group.y = 0u;
                group.z += 1u;
            }
        }
    }
",
    );
}

pub(super) fn load_image(sources: &[Source], registers: Registers) -> String {
    let Register::Uav(slot) = sources[1].register else {
        unreachable!("validated typed UAV load");
    };
    let address = source_bits(sources[0], registers);
    let swizzle: String = sources[1].swizzle.into_iter().map(lane).collect();
    format!("cs_read_image{slot}({address}).{swizzle}")
}

pub(in crate::shaders::dxbc) fn emit_storage_textures(
    result: &mut String,
    bindings: &[StorageTextureUse],
    formats: &[Option<StorageTextureFormat>; UAV_SLOTS],
    atomic_groups: &AtomicTexturePages,
    [group, base]: [u32; 2],
) {
    let count = atomic_texture_buffer_count(atomic_groups);
    if count != 0
        || formats
            .iter()
            .any(|format| matches!(format, Some(StorageTextureFormat::Shared { .. })))
        || bindings
            .iter()
            .any(|binding| binding.dimensions_only() && formats[binding.slot as usize].is_some())
    {
        let metadata = STORAGE_TEXTURE_METADATA;
        let metadata_words = super::super::storage_texture_metadata_slots(bindings) * 2;
        writeln!(result, "@group({group}) @binding({metadata}) var<uniform> cs_image_metadata: array<{BITS}, {metadata_words}>;").unwrap();
    }
    for arena in 0..count {
        let binding = STORAGE_TEXTURE_ATOMIC_DATA_BASE + arena;
        writeln!(result, "@group({group}) @binding({binding}) var<storage, read_write> cs_atomic_image_data{arena}: array<atomic<u32>>;").unwrap();
    }
    for &binding in bindings {
        let slot = binding.slot;
        let format = formats[slot as usize];
        let ordered = matches!(
            format,
            Some(
                StorageTextureFormat::OrderedAtomic(_)
                    | StorageTextureFormat::Shared { ordered: true, .. }
            )
        );
        if binding.dimensions {
            super::resource_info::emit_uav(
                result,
                binding,
                format.is_some(),
                binding.atomic() && !ordered
                    || matches!(
                        format,
                        Some(
                            StorageTextureFormat::Packed(_)
                                | StorageTextureFormat::Sparse(_)
                                | StorageTextureFormat::Shared { .. }
                        )
                    ),
            );
            if binding.dimensions_only() {
                continue;
            }
        }
        if binding.atomic() && !ordered {
            emit_atomic_image(
                result,
                binding,
                atomic_groups[slot as usize],
                matches!(format, Some(StorageTextureFormat::Sparse(_))),
            );
            continue;
        }
        if let Some(StorageTextureFormat::Packed(store) | StorageTextureFormat::Sparse(store)) =
            format
        {
            let arena = atomic_groups[slot as usize].unwrap();
            let sparse = matches!(format, Some(StorageTextureFormat::Sparse(_)));
            if store.single_component_word() {
                emit_atomic_image(result, binding, Some(arena), sparse);
            } else {
                packed::emit(result, binding, store, arena, sparse);
            }
            continue;
        }
        let Some((format, shared)) = format.and_then(|format| match format {
            StorageTextureFormat::Native(format) | StorageTextureFormat::OrderedAtomic(format) => {
                Some((format, None))
            }
            StorageTextureFormat::Shared { format, slot, .. } => {
                Some((format, Some(u32::from(slot))))
            }
            StorageTextureFormat::Packed(_) | StorageTextureFormat::Sparse(_) => None,
        }) else {
            if binding.read {
                writeln!(
                    result,
                    "fn cs_read_image{slot}(address: {BITS}) -> {BITS} {{ return {BITS}(0u); }}"
                )
                .unwrap();
            }
            if binding.write {
                writeln!(
                    result,
                    "fn cs_write_image{slot}(address: {BITS}, value: {BITS}) {{}}"
                )
                .unwrap();
            }
            continue;
        };
        let physical_slot = shared.unwrap_or(slot);
        let image = format!("cs_image{physical_slot}");
        let (dimension, coordinate, bound, layer) = match binding.dimension {
            TextureDimension::D1 => (
                "2d",
                "vec2<i32>(i32(address.x), 0)",
                "address.x >= size.x",
                None,
            ),
            TextureDimension::D1Array => (
                "2d_array",
                "vec2<i32>(i32(address.x), 0)",
                "address.x >= size.x",
                Some("address.y"),
            ),
            TextureDimension::D2 => (
                "2d",
                "vec2<i32>(address.xy)",
                "any(address.xy >= size)",
                None,
            ),
            TextureDimension::D2Array => (
                "2d_array",
                "vec2<i32>(address.xy)",
                "any(address.xy >= size)",
                Some("address.z"),
            ),
            TextureDimension::D3 => (
                "3d",
                "vec3<i32>(address.xyz)",
                "any(address.xyz >= size)",
                None,
            ),
            _ => unreachable!("validated typed UAV dimension"),
        };
        let read_write = ordered || shared.is_some();
        let access = match (binding.read || read_write, binding.write || read_write) {
            (true, true) => "read_write",
            (true, false) => "read",
            (false, _) => "write",
        };
        let float_bits = ordered && binding.component == TextureComponent::Float;
        let scalar = match binding.component {
            TextureComponent::Float if float_bits => "u32",
            TextureComponent::Float => "f32",
            TextureComponent::Uint => "u32",
            TextureComponent::Sint => "i32",
        };
        if physical_slot == slot {
            let index = crate::shaders::dxbc::storage_texture_binding(base, slot);
            let dimension = if shared.is_some() {
                "2d_array"
            } else {
                dimension
            };
            writeln!(result,
                "@group({group}) @binding({index}) var {image}: texture_storage_{dimension}<{format}, {access}>;"
            ).unwrap();
        }
        let (setup, coordinate, bound) = if shared.is_some() {
            let coords = buffer_image_coord(binding.dimension);
            let shape = slot * 2;
            let offset = shape + 1;
            (
                format!("let p = {coords};\n    let size = cs_image_metadata[{shape}].xyz;"),
                format!(
                    "vec2<i32>(p.xy + cs_image_metadata[{offset}].xy), i32(p.z + cs_image_metadata[{offset}].z)"
                ),
                "any(p >= size)".into(),
            )
        } else {
            let setup = format!("let size = textureDimensions({image});");
            if let Some(layer) = layer {
                (
                    setup,
                    format!("{coordinate}, i32({layer})"),
                    format!("{bound} || {layer} >= textureNumLayers({image})"),
                )
            } else {
                (setup, coordinate.to_owned(), bound.to_owned())
            }
        };
        if ordered {
            writeln!(
                result,
                "fn cs_image_contains{slot}(address: {BITS}) -> bool {{
    {setup}
    return !({bound});
}}"
            )
            .unwrap();
        }
        if binding.read || ordered {
            let alpha = if format.starts_with("rgba") || format.starts_with("bgra") {
                "0u"
            } else if binding.component == TextureComponent::Float {
                "0x3f800000u"
            } else {
                "1u"
            };
            let load = format!("textureLoad({image}, {coordinate})");
            let loaded = if float_bits {
                format!("{BITS}({load}.x, 0u, 0u, {alpha})")
            } else {
                format!("bitcast<{BITS}>({load})")
            };
            writeln!(
                result,
                "fn cs_read_image{slot}(address: {BITS}) -> {BITS} {{
    {setup}
    if {bound} {{ return {BITS}(0u, 0u, 0u, {alpha}); }}
    return {loaded};
}}"
            )
            .unwrap();
        }
        if binding.write || ordered {
            writeln!(
                result,
                "fn cs_write_image{slot}(address: {BITS}, value: {BITS}) {{
    {setup}
    if {bound} {{ return; }}
    textureStore({image}, {coordinate}, bitcast<vec4<{scalar}>>(value));
}}"
            )
            .unwrap();
        }
        if ordered {
            atomic::emit_ordered_image(result, slot, texture_atomic_ops(binding));
        }
    }
}

fn texture_atomic_ops(binding: StorageTextureUse) -> impl Iterator<Item = AtomicOp> + Clone {
    AtomicOp::ALL
        .into_iter()
        .filter(move |operation| binding.atomic_ops & operation.bit() != 0)
}

fn emit_atomic_image(
    result: &mut String,
    binding: StorageTextureUse,
    arena: Option<[u8; 2]>,
    sparse: bool,
) {
    let slot = binding.slot;
    let functions = texture_atomic_ops(binding);
    if let Some([first, pages]) = arena {
        let data: Vec<_> = (first..first + pages)
            .map(|group| format!("cs_atomic_image_data{group}"))
            .collect();
        if sparse {
            emit_sparse_image_range(result, binding, 4, &format!("cs_image_range{slot}"));
        } else {
            let shape_index = slot * 2;
            let offset_index = shape_index + 1;
            let coord = buffer_image_coord(binding.dimension);
            let address = if pages == 1 {
                "return vec2<u32>(location.x + row * shape.w + p.x, 1u);"
            } else {
                "return vec2<u32>(location.x + (row % location.y) * shape.w + p.x, row / location.y + 1u);"
            };
            writeln!(
                result,
                "fn cs_image_range{slot}(address: {BITS}) -> vec2<u32> {{
    let p = {coord};
    let shape = cs_image_metadata[{shape_index}];
    if any(p >= shape.xyz) {{ return vec2<u32>(0u); }}
    let location = cs_image_metadata[{offset_index}];
    let row = p.z * shape.y + p.y;
    {address}
}}"
            )
            .unwrap();
        }
        atomic::emit_buffer_image(result, slot, &data, functions);
        if binding.read {
            let alpha = if binding.component == TextureComponent::Float {
                "0x3f800000u"
            } else {
                "1u"
            };
            writeln!(result, "fn cs_read_image{slot}(address: {BITS}) -> {BITS} {{\n    let span = cs_image_range{slot}(address);").unwrap();
            let read = |buffer: &str| {
                format!("return {BITS}(atomicLoad(&{buffer}[span.x]), 0u, 0u, {alpha});")
            };
            emit_atomic_page_access(result, &data, read);
            writeln!(result, "    return {BITS}(0u, 0u, 0u, {alpha});\n}}").unwrap();
        }
        if binding.write {
            writeln!(result, "fn cs_write_image{slot}(address: {BITS}, value: {BITS}) {{\n    let span = cs_image_range{slot}(address);").unwrap();
            let write = |buffer: &str| format!("atomicStore(&{buffer}[span.x], value.x);");
            emit_atomic_page_access(result, &data, write);
            result.push_str("}\n");
        }
    } else {
        atomic::emit_null_image(result, slot, functions);
        if binding.read {
            writeln!(
                result,
                "fn cs_read_image{slot}(address: {BITS}) -> {BITS} {{ return {BITS}(0u); }}"
            )
            .unwrap();
        }
        if binding.write {
            writeln!(
                result,
                "fn cs_write_image{slot}(address: {BITS}, value: {BITS}) {{}}"
            )
            .unwrap();
        }
    }
}

fn emit_sparse_image_range(
    result: &mut String,
    binding: StorageTextureUse,
    bytes: u32,
    name: &str,
) {
    let coord = buffer_image_coord(binding.dimension);
    let shape_index = binding.slot * 2;
    let location_index = shape_index + 1;
    writeln!(result, "
fn {name}(address: {BITS}) -> vec3u {{
    let p = {coord};
    let shape = cs_image_metadata[{shape_index}].xyz;
    if any(p >= shape) {{ return vec3u(0u); }}
    let config = cs_image_metadata[{location_index}];
    let layer = config.x + p.z * 5u;
    let table = atomicLoad(&cs_atomic_image_data0[layer]);
    let base = atomicLoad(&cs_atomic_image_data0[layer + 1u]);
    let width = atomicLoad(&cs_atomic_image_data0[layer + 2u]);
    var offset = base + (p.x + p.y * shape.x) * {bytes}u;
    var cell = table + offset / 65536u;
    offset %= 65536u;
    if width != 0u {{
        let height = atomicLoad(&cs_atomic_image_data0[layer + 3u]);
        let pitch = atomicLoad(&cs_atomic_image_data0[layer + 4u]);
        offset = base + ((p.x % width) + (p.y % height) * width) * {bytes}u;
        cell = table + p.x / width + (p.y / height) * pitch;
    }}
    let physical = atomicLoad(&cs_atomic_image_data0[cell]);
    if physical == 0u {{ /* DXBC unmapped access */ return vec3u(0u); }}
    let page = physical - 1u;
    return vec3u((page % config.y) * 16384u + offset / 4u, page / config.y + 1u, (offset % 4u) * 8u);
}}").unwrap();
}

fn buffer_image_coord(dimension: TextureDimension) -> &'static str {
    match dimension {
        TextureDimension::D1 => "vec3<u32>(address.x, 0u, 0u)",
        TextureDimension::D1Array => "vec3<u32>(address.x, 0u, address.y)",
        TextureDimension::D2 => "vec3<u32>(address.xy, 0u)",
        TextureDimension::D2Array | TextureDimension::D3 => "address.xyz",
        _ => unreachable!("valid buffer-backed UAV shape"),
    }
}

fn emit_atomic_page_access(result: &mut String, data: &[String], body: impl Fn(&str) -> String) {
    if data.len() == 1 {
        writeln!(result, "    if span.y != 0u {{ {} }}", body(&data[0])).unwrap();
        return;
    }
    result.push_str("    switch span.y {\n");
    for (index, buffer) in data.iter().enumerate() {
        writeln!(
            result,
            "        case {}u: {{ {} }}",
            index + 1,
            body(buffer)
        )
        .unwrap();
    }
    result.push_str("        default: {}\n    }\n");
}
