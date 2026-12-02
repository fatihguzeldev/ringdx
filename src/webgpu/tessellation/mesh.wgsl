/*
    Copyright (c) Microsoft Corporation

    Permission is hereby granted, free of charge, to any person obtaining a copy
   of this software and associated documentation files (the "Software"), to deal
   in the Software without restriction, including without limitation the rights
   to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
   copies of the Software, and to permit persons to whom the Software is
   furnished to do so, subject to the following conditions:

    The above copyright notice and this permission notice shall be included in
   all copies or substantial portions of the Software.

    THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
   IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
   FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
   AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
   LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
   OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
   SOFTWARE.
*/

struct MeshParams {
    // Patch count, hull patch stride, hull control stride, domain register stride.
    strides: vec4<u32>,
    edges: vec4<u32>,
    // Interior factor word addresses followed by partition mode and output primitive.
    inside: vec4<u32>,
}

const MAX_POINTS = 4225u;
const MAX_INDICES = 24576u;
const ONE = 65536u;
const HALF = 32768u;

@group(0) @binding(0) var<storage, read> patch_data: array<u32>;
@group(0) @binding(1) var<storage, read_write> points: array<vec4<u32>>;
@group(0) @binding(2) var<storage, read_write> indices: array<u32>;
@group(0) @binding(3) var<storage, read_write> counts: array<vec4<u32>>;
@group(0) @binding(4) var<uniform> params: MeshParams;

struct Edge {
    fixed: u32,
    odd: bool,
    count: u32,
    half_points: u32,
    split: u32,
    fraction: u32,
    floor_step: u32,
    ceil_step: u32,
}

fn is_nan(bits: u32) -> bool {
    return (bits & 0x7fffffffu) > 0x7f800000u;
}

fn positive_factor(bits: u32) -> bool {
    return bits != 0u && bits <= 0x7f800000u;
}

fn read_factor(base: u32, offset: u32) -> f32 {
    let bits = patch_data[base + offset];
    if is_nan(bits) || bits >> 31u != 0u {
        return 0.0;
    }
    return bitcast<f32>(min(bits, 0x42800000u));
}

fn round_even(x: f32) -> u32 {
    let whole = u32(x);
    let fraction = x - f32(whole);
    return whole + u32(fraction > 0.5 || (fraction == 0.5 && (whole & 1u) != 0u));
}

fn fixed_inv(segments: u32) -> u32 {
    let whole = ONE / segments;
    let remainder = ONE - whole * segments;
    return whole + u32(remainder * 2u > segments || (remainder * 2u == segments && (whole & 1u) != 0u));
}

fn remove_top_bit(bits: u32) -> u32 {
    if bits == 0u {
        return 0u;
    }
    return bits & ~(1u << firstLeadingBit(bits));
}

fn edge(factor: f32, mode: u32, force_frame: bool, interior: bool) -> Edge {
    let minimum = select(1.0, 2.0, mode == 3u);
    let framed_minimum = select(minimum, 1.0000152587890625, mode == 2u && force_frame);
    let maximum = select(64.0, 63.0, mode == 2u);
    var f = clamp(factor, framed_minimum, maximum);
    if mode <= 1u {
        f = ceil(f);
    }
    let odd = mode == 2u || (mode <= 1u && (u32(f) & 1u) != 0u && (!interior || f != 1.0));
    let fixed = round_even(f * f32(ONE));
    let sub = u32(odd);
    let num_points = (((fixed + sub * ONE + 1u) / 2u + ONE - 1u) / ONE) * 2u + 1u - sub;
    var half_factor = (fixed + 1u) / 2u;
    if odd || half_factor == HALF {
        half_factor += HALF;
    }
    let lo = half_factor / ONE;
    let hi = (half_factor + ONE - 1u) / ONE;
    var split = hi + 1u;
    if lo != hi {
        if odd {
            if lo == 1u {
                split = 0u;
            } else {
                split = (remove_top_bit(lo - 1u) << 1u) + 1u;
            }
        } else {
            split = (remove_top_bit(lo) << 1u) + 1u;
        }
    }
    return Edge(fixed, odd, num_points, hi, split, half_factor % ONE,
        fixed_inv(lo * 2u - sub), fixed_inv(hi * 2u - sub));
}

fn place(factor: Edge, point: u32) -> u32 {
    let flip = point >= factor.half_points;
    let at = select(point, factor.half_points * 2u - point - u32(factor.odd), flip);
    if at == factor.half_points {
        return HALF;
    }
    let lower = at - u32(at > factor.split);
    let location = (lower * factor.floor_step * (ONE - factor.fraction)
        + at * factor.ceil_step * factor.fraction + HALF) >> 16u;
    return select(location, ONE - location, flip);
}

struct Mesh {
    row: u32,
    point_count: u32,
    index_count: u32,
}

fn point(mesh: ptr<function, Mesh>, uv: vec2<u32>) {
    let u = f32(uv.x) * (1.0 / 65536.0);
    let v = f32(uv.y) * (1.0 / 65536.0);
    let w = f32(ONE - min(uv.x + uv.y, ONE)) * (1.0 / 65536.0);
    points[(*mesh).row * MAX_POINTS + (*mesh).point_count] =
        vec4<u32>(bitcast<vec3<u32>>(vec3<f32>(u, v, w)), (*mesh).row);
    (*mesh).point_count += 1u;
}

fn index(mesh: ptr<function, Mesh>, value: u32) {
    indices[(*mesh).row * MAX_INDICES + (*mesh).index_count] = value;
    (*mesh).index_count += 1u;
}

fn triangle(mesh: ptr<function, Mesh>, a: u32, b: u32, c: u32) {
    let reverse = params.inside.w == 3u;
    index(mesh, a);
    index(mesh, select(b, c, reverse));
    index(mesh, select(c, b, reverse));
}

fn mesh_isoline(mesh: ptr<function, Mesh>, base: u32) {
    if !positive_factor(patch_data[base + params.edges.x])
        || !positive_factor(patch_data[base + params.edges.y]) {
        return;
    }
    let density = edge(read_factor(base, params.edges.x), 0u, false, false);
    let detail = edge(read_factor(base, params.edges.y), params.inside.z, false, false);
    for (var line = 0u; line + 1u < density.count; line += 1u) {
        let v = place(density, line);
        for (var x = 0u; x < detail.count; x += 1u) {
            point(mesh, vec2<u32>(place(detail, x), v));
            if params.inside.w == 1u && x != 0u {
                let at = line * detail.count + x;
                index(mesh, at - 1u);
                index(mesh, at);
            }
        }
    }
}

// The fixed-function stage dispatches one independent invocation per input patch.
@compute @workgroup_size(64)
fn subdivide(@builtin(global_invocation_id) inv: vec3<u32>) {
    if inv.x >= params.strides.x {
        return;
    }
    var mesh = Mesh(inv.x, 0u, 0u);
    let base = inv.x * params.strides.y * 4u;
    fixed_domain(&mesh, base);
    if params.inside.w == 0u {
        for (var at = 0u; at < mesh.point_count; at += 1u) {
            index(&mesh, at);
        }
    }
    counts[inv.x] = vec4<u32>(mesh.point_count, mesh.index_count, 0u, 0u);
}
