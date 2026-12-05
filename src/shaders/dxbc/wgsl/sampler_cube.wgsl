struct DxCubeProjection {
    face: u32,
    plane: vec3<f32>,
}

fn dx_cube_plane(face: u32, xyz: vec3<f32>) -> vec3<f32> {
    switch face {
        case 0u: { return vec3<f32>(-xyz.z, -xyz.y, xyz.x); }
        case 1u: { return vec3<f32>(xyz.z, -xyz.y, -xyz.x); }
        case 2u: { return vec3<f32>(xyz.x, xyz.z, xyz.y); }
        case 3u: { return vec3<f32>(xyz.x, -xyz.z, -xyz.y); }
        case 4u: { return vec3<f32>(xyz.x, -xyz.y, xyz.z); }
        default: { return vec3<f32>(-xyz.x, -xyz.y, -xyz.z); }
    }
}

fn dx_cube_project(direction: vec3<f32>) -> DxCubeProjection {
    let v = abs(direction);
    var face = select(1u, 0u, direction.x >= 0.0);
    if v.z >= max(v.x, v.y) {
        face = select(5u, 4u, direction.z >= 0.0);
    } else if v.y >= v.x {
        face = select(3u, 2u, direction.y >= 0.0);
    }
    var plane = dx_cube_plane(face, direction);
    if plane.z == 0.0 { plane.z = 1.0; }
    return DxCubeProjection(face, plane);
}

fn dx_cube_uv(point: DxCubeProjection) -> vec2<f32> {
    return (point.plane.xy / point.plane.z) * 0.5 + vec2<f32>(0.5);
}

fn dx_cube_gradient(point: DxCubeProjection, gradient: vec3<f32>) -> vec3<f32> {
    let delta = dx_cube_plane(point.face, gradient);
    let derivative = (delta.xy - point.plane.xy / point.plane.z * delta.z) * (0.5 / point.plane.z);
    return vec3<f32>(derivative, 0.0);
}

fn dx_cube_direction(face: u32, uv: vec2<f32>) -> vec3<f32> {
    switch face {
        case 0u: { return vec3<f32>(1.0, -uv.y, -uv.x); }
        case 1u: { return vec3<f32>(-1.0, -uv.y, uv.x); }
        case 2u: { return vec3<f32>(uv.x, 1.0, uv.y); }
        case 3u: { return vec3<f32>(uv.x, -1.0, -uv.y); }
        case 4u: { return vec3<f32>(uv.x, -uv.y, 1.0); }
        default: { return vec3<f32>(-uv.x, -uv.y, -1.0); }
    }
}

struct DxCubeTexel {
    texel: vec2<i32>,
    layer: i32,
}

fn dx_cube_edge_address(tap: vec2<i32>, size: vec2<i32>, layer: i32) -> DxCubeTexel {
    let virtual_uv = ((vec2<f32>(tap) + vec2<f32>(0.5)) / vec2<f32>(size)) * 2.0 - vec2<f32>(1.0);
    let direction = dx_cube_direction(u32(layer) % 6u, virtual_uv);
    let point = dx_cube_project(direction);
    let texel = clamp(vec2<i32>(floor(dx_cube_uv(point) * vec2<f32>(size))), vec2<i32>(0), size - vec2<i32>(1));
    return DxCubeTexel(texel, layer - (layer % 6) + i32(point.face));
}

fn dx_cube_edge_tap(tex: texture_2d_array<f32>, tap: vec2<i32>, size: vec2<i32>, layer: i32, lod: i32, comparison: DxSamplerComparison) -> vec4<f32> {
    let address = dx_cube_edge_address(tap, size, layer);
    return dx_compare_sample(textureLoad(tex, address.texel, address.layer, lod), comparison);
}

fn dx_cube_tap(tex: texture_2d_array<f32>, tap: vec2<i32>, size: vec2<i32>, layer: i32, lod: i32, comparison: DxSamplerComparison, reduction: u32) -> vec4<f32> {
    let in_range = clamp(tap, vec2<i32>(0), size - vec2<i32>(1));
    let outside = tap != in_range;
    if !any(outside) {
        return dx_compare_sample(textureLoad(tex, tap, layer, lod), comparison);
    }
    if all(outside) {
        // Direct3D permits distributing the absent corner tap's weight to the two neighbouring faces.
        let x = dx_cube_edge_tap(tex, vec2<i32>(tap.x, in_range.y), size, layer, lod, comparison);
        let y = dx_cube_edge_tap(tex, vec2<i32>(in_range.x, tap.y), size, layer, lod, comparison);
        if reduction != 0u { return dx_reduce_pair(x, y, reduction); }
        return (x + y) * 0.5;
    }
    return dx_cube_edge_tap(tex, tap, size, layer, lod, comparison);
}
