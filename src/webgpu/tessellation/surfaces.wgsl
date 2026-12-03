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

// The fixed tessellator stitches vertex rows in ruler order so the same
// transition is mirrored at each side. Spans describe wrapped rings and
// reversed center rows without modifying the generated vertex indices.
struct Span {
    start: u32,
    count: u32,
    last: u32,
    descending: bool,
}

fn span(start: u32, count: u32) -> Span {
    return Span(start, count, start + count - 1u, false);
}

fn at(row: Span, i: u32) -> u32 {
    if i + 1u == row.count {
        return row.last;
    }
    return select(row.start + i, row.start - i, row.descending);
}

const RULER = array<u32, 33>(
    0u, 32u, 16u, 8u, 17u, 4u, 18u, 9u, 19u, 2u, 20u, 10u, 21u, 5u, 22u, 11u, 23u,
    1u, 24u, 12u, 25u, 6u, 26u, 13u, 27u, 3u, 28u, 14u, 29u, 7u, 30u, 15u, 31u,
);

fn transition(mesh: ptr<function, Mesh>, inner: Span, outer: Span, m: Edge, n: Edge) {
    let half_in = m.half_points - u32(m.odd);
    let half_out = n.half_points - u32(n.odd);
    var i = 0u;
    var o = 0u;
    if half_out != 0u {
        triangle(mesh, at(outer, o), at(outer, o + 1u), at(inner, i));
        o += 1u;
    }
    for (var j = 1u; j < 33u; j += 1u) {
        let marker = RULER[j];
        if marker < half_in {
            triangle(mesh, at(inner, i), at(outer, o), at(inner, i + 1u));
            i += 1u;
        }
        if marker < half_out {
            triangle(mesh, at(outer, o), at(outer, o + 1u), at(inner, i));
            o += 1u;
        }
    }
    if m.odd && n.odd {
        triangle(mesh, at(inner, i), at(outer, o), at(inner, i + 1u));
        triangle(mesh, at(inner, i + 1u), at(outer, o), at(outer, o + 1u));
        i += 1u;
        o += 1u;
    } else if m.odd {
        triangle(mesh, at(inner, i), at(outer, o), at(inner, i + 1u));
        i += 1u;
    } else if n.odd {
        triangle(mesh, at(inner, i), at(outer, o), at(outer, o + 1u));
        o += 1u;
    }
    for (var j = 32u; j != 0u; j -= 1u) {
        let marker = RULER[j];
        if marker < half_out {
            triangle(mesh, at(outer, o), at(outer, o + 1u), at(inner, i));
            o += 1u;
        }
        if marker < half_in {
            triangle(mesh, at(inner, i), at(outer, o), at(inner, i + 1u));
            i += 1u;
        }
    }
    if half_out != 0u {
        triangle(mesh, at(outer, o), at(outer, o + 1u), at(inner, i));
    }
}

const FORWARD = 0u;
const CENTER_REVERSED = 1u;
const MIRRORED = 2u;

fn regular(mesh: ptr<function, Mesh>, inner: Span, outer: Span, trapezoid: bool, diagonal: u32) {
    let extra = u32(trapezoid);
    if trapezoid {
        triangle(mesh, at(outer, 0u), at(outer, 1u), at(inner, 0u));
    }
    for (var i = 0u; i + 1u < inner.count; i += 1u) {
        let a = at(inner, i);
        let b = at(inner, i + 1u);
        let c = at(outer, i + extra);
        let d = at(outer, i + extra + 1u);
        if (diagonal == MIRRORED && i < inner.count / 2u)
            || (diagonal == CENTER_REVERSED && i == inner.count / 2u - 1u) {
            triangle(mesh, c, b, a);
            triangle(mesh, c, d, b);
        } else if diagonal == CENTER_REVERSED {
            triangle(mesh, c, d, a);
            triangle(mesh, a, d, b);
        } else {
            triangle(mesh, a, c, d);
            triangle(mesh, a, d, b);
        }
    }
    if trapezoid {
        triangle(mesh, at(outer, inner.count), at(outer, inner.count + 1u),
            at(inner, inner.count - 1u));
    }
}

fn mesh_triangle(mesh: ptr<function, Mesh>, base: u32) {
    let mode = params.inside.z;
    var exterior: array<Edge, 3>;
    var force_frame = false;
    for (var e = 0u; e < 3u; e += 1u) {
        let slot = params.edges[e];
        if !positive_factor(patch_data[base + slot]) {
            return;
        }
        let value = read_factor(base, slot);
        force_frame = force_frame || value > 1.00000762939453125;
        exterior[e] = edge(value, mode, false, false);
    }
    let interior = edge(read_factor(base, params.inside.x), mode, force_frame, true);
    if interior.fixed == ONE && all(vec3<u32>(exterior[0].fixed, exterior[1].fixed, exterior[2].fixed) == vec3<u32>(ONE)) {
        let first = (*mesh).point_count;
        for (var corner = 0u; corner < 3u; corner++) {
            point(mesh, unit_triangle_point(corner));
            if params.inside.w != 0u {
                index(mesh, first + unit_triangle_corner(corner, params.inside.w == 3u));
            }
        }
        return;
    }
    let edge_starts = (*mesh).point_count;
    for (var e = 0u; e < 3u; e += 1u) {
        let f = exterior[e];
        let end = f.count - 1u;
        for (var i = 0u; i < end; i += 1u) {
            let value = place(f, select(end - i, i, e == 1u));
            let coordinate = select(vec2<u32>(value, select(0u, ONE - value, e == 2u)),
                vec2<u32>(0u, value), e == 0u);
            point(mesh, coordinate);
        }
    }
    let interior_count = max(select(3u, 4u, interior.odd), interior.count);
    let inside_start = (*mesh).point_count;
    for (var ring = 1u; ring < interior_count / 2u; ring += 1u) {
        let end = interior_count - 1u - ring;
        let shrink = (place(interior, ring) * 43690u + HALF) >> 16u;
        for (var e = 0u; e < 3u; e += 1u) {
            for (var i = ring; i < end; i += 1u) {
                let value = place(interior, select(end - (i - ring), i, e == 1u)) - (shrink + 1u) / 2u;
                let coordinate = select(vec2<u32>(value, select(shrink, ONE - value - shrink, e == 2u)),
                    vec2<u32>(shrink, value), e == 0u);
                point(mesh, coordinate);
            }
        }
    }
    if !interior.odd {
        point(mesh, vec2<u32>(21845u));
    }
    if params.inside.w == 0u {
        return;
    }
    var inside = inside_start;
    var outside = edge_starts;
    for (var ring = 1u; ring < (interior_count + 1u) / 2u; ring += 1u) {
        let count = interior_count - 2u * ring;
        let inside_first = inside;
        let outside_first = outside;
        for (var e = 0u; e < 3u; e += 1u) {
            let outer_count = select(count + 2u, exterior[e].count, ring == 1u);
            var inner = span(inside, count);
            var outer = span(outside, outer_count);
            if e == 2u {
                inner.last = inside_first;
                outer.last = outside_first;
            }
            if ring == 1u {
                transition(mesh, inner, outer, interior, exterior[e]);
            } else {
                regular(mesh, inner, outer, true, MIRRORED);
            }
            inside += count - 1u;
            outside += outer_count - 1u;
        }
    }
    if interior.odd {
        triangle(mesh, outside, outside + 1u, outside + 2u);
    }
}

fn mesh_quad(mesh: ptr<function, Mesh>, base: u32) {
    let mode = params.inside.z;
    let inside_values = vec2<f32>(read_factor(base, params.inside.x), read_factor(base, params.inside.y));
    var exterior: array<Edge, 4>;
    var force_frame = any(inside_values > vec2<f32>(1.00000762939453125));
    for (var e = 0u; e < 4u; e += 1u) {
        let slot = params.edges[e];
        if !positive_factor(patch_data[base + slot]) {
            return;
        }
        let f = read_factor(base, slot);
        force_frame = force_frame || f > 1.00000762939453125;
        exterior[e] = edge(f, mode, false, false);
    }
    let interior = array<Edge, 2>(
        edge(inside_values.x, mode, force_frame, true),
        edge(inside_values.y, mode, force_frame, true),
    );
    if interior[0].fixed == ONE && interior[1].fixed == ONE &&
        all(vec4<u32>(exterior[0].fixed, exterior[1].fixed, exterior[2].fixed, exterior[3].fixed) == vec4<u32>(ONE)) {
        point(mesh, vec2<u32>(0u, 0u));
        point(mesh, vec2<u32>(ONE, 0u));
        point(mesh, vec2<u32>(ONE, ONE));
        point(mesh, vec2<u32>(0u, ONE));
        if params.inside.w != 0u {
            triangle(mesh, 0u, 1u, 3u);
            triangle(mesh, 1u, 2u, 3u);
        }
        return;
    }
    let odd = vec2<bool>(interior[0].odd, interior[1].odd);
    let interior_count = max(select(vec2<u32>(3u), vec2<u32>(4u), odd),
        vec2<u32>(interior[0].count, interior[1].count));
    var outer_counts = vec4<u32>(exterior[0].count, exterior[1].count, exterior[2].count, exterior[3].count);
    for (var e = 0u; e < 4u; e += 1u) {
        let end = outer_counts[e] - 1u;
        for (var i = 0u; i < end; i += 1u) {
            let value = place(exterior[e], select(end - i, i, e == 1u || e == 2u));
            let uv = select(vec2<u32>(select(0u, ONE, e == 2u), value),
                vec2<u32>(value, select(0u, ONE, e == 3u)), (e & 1u) != 0u);
            point(mesh, uv);
        }
    }
    var inside = (*mesh).point_count;
    let min_count = min(interior_count.x, interior_count.y);
    let rings = min_count / 2u;
    for (var ring = 1u; ring < rings; ring += 1u) {
        let end = interior_count - vec2<u32>(1u + ring);
        for (var e = 0u; e < 4u; e += 1u) {
            let a = e & 1u;
            let b = 1u - a;
            let base = place(interior[a], select(ring, end[a], e >= 2u));
            for (var i = ring; i < end[b]; i += 1u) {
                let value = place(interior[b], select(end[b] - (i - ring), i, e == 1u || e == 2u));
                let uv = select(vec2<u32>(base, value), vec2<u32>(value, base), a == 1u);
                point(mesh, uv);
            }
        }
    }
    let major = select(1u, 0u, interior_count.x > interior_count.y);
    let minor = 1u - major;
    if !odd[minor] {
        let end = interior_count[major] - 1u - rings;
        for (var i = rings; i <= end; i += 1u) {
            let value = place(interior[major], select(end - (i - rings), i, major == 0u));
            point(mesh, select(vec2<u32>(HALF, value), vec2<u32>(value, HALF), major == 0u));
        }
    }
    if params.inside.w == 0u {
        return;
    }
    let last_even_ring = (interior_count + vec2<u32>(1u)) / 2u - vec2<u32>(1u);
    var outside = 0u;
    for (var ring = 1u; ring < (min_count + 1u) / 2u; ring += 1u) {
        let remaining = interior_count - vec2<u32>(2u * ring);
        let first_inside = inside;
        let first_outside = outside;
        for (var e = 0u; e < 4u; e += 1u) {
            let axis = (e + 1u) & 1u;
            let count = remaining[axis];
            let is_row = !odd[1u - axis] && ring == last_even_ring[1u - axis];
            var inner = span(inside, count);
            var outer = span(outside, outer_counts[e]);
            if e == 3u {
                outer.last = first_outside;
                if is_row {
                    inner = Span(inside, count, inside - (count - 1u), true);
                } else {
                    inner.last = first_inside;
                }
            } else if e == 2u && is_row {
                inner = Span(inside, count, inside - (count - 1u), true);
            }
            if ring == 1u {
                transition(mesh, inner, outer, interior[axis], exterior[e]);
            } else {
                regular(mesh, inner, outer, true, MIRRORED);
            }
            outside += outer_counts[e] - 1u;
            if e == 2u && is_row {
                inside -= count - 1u;
            } else {
                inside += count - 1u;
            }
            outer_counts[e] = count;
        }
    }
    if odd[minor] {
        let quads = 2u * (interior_count[major] / 2u - interior_count[minor] / 2u)
            + select(2u, 1u, odd[major]);
        if major == 0u {
            let start = outside + quads + 2u;
            // The first index wraps to the first vertex of the ring and the
            // remaining span walks back over the opposite side of the strip.
            let outer = span(outside + 1u, quads + 1u);
            triangle(mesh, outside, at(outer, 0u), at(outer, 1u));
            triangle(mesh, outside, at(outer, 1u), start + quads - 1u);
            if quads > 1u {
                regular(mesh, Span(start + quads - 1u, quads, start, true),
                    span(outside + 2u, quads), false, FORWARD);
            }
        } else {
            let start = outside + quads + 1u;
            regular(mesh, Span(start + quads, quads + 1u, start, true),
                span(outside, quads + 1u), false, select(FORWARD, CENTER_REVERSED, odd.x && odd.y));
        }
    }
}
