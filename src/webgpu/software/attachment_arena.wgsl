struct Transfer {
    range: vec4u,
    shifts: vec4u,
}

@group(0) @binding(0) var<storage, read_write> attachment_slab: array<u32>;
@group(0) @binding(1) var attachment_arena: texture_storage_2d_array<r32uint, read_write>;
@group(0) @binding(2) var<uniform> transfer: Transfer;

fn attachment_arena_address(word: u32) -> vec3i {
    let width = 1u << transfer.shifts.x;
    let height = 1u << transfer.shifts.y;
    let row = word >> transfer.shifts.x;
    return vec3i(i32(word & (width - 1u)), i32(row & (height - 1u)), i32(row >> transfer.shifts.y));
}

@compute @workgroup_size(64)
fn gather_attachment(@builtin(global_invocation_id) position: vec3u) {
    let local = position.x + position.y * transfer.range.w;
    if local >= transfer.range.z { return; }
    let address = attachment_arena_address(transfer.range.y + local);
    textureStore(attachment_arena, address.xy, address.z, vec4u(attachment_slab[transfer.range.x + local], 0u, 0u, 0u));
}

@compute @workgroup_size(64)
fn scatter_attachment(@builtin(global_invocation_id) position: vec3u) {
    let local = position.x + position.y * transfer.range.w;
    if local >= transfer.range.z { return; }
    let address = attachment_arena_address(transfer.range.y + local);
    attachment_slab[transfer.range.x + local] = textureLoad(attachment_arena, address.xy, address.z).x;
}
