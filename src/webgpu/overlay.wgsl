struct Quad {
    bounds: vec4f,
    rect: vec4f,
    clip: vec4f,
    inverse: vec4f,
    offset_radii: vec4f,
    color: vec4f,
    source: vec4f,
    params: vec4f,
}
@group(0) @binding(0) var<storage, read> quads: array<Quad>;
@group(0) @binding(1) var pixels: texture_2d<f32>;
@group(0) @binding(2) var bilinear: sampler;
@group(0) @binding(3) var mask: texture_2d<f32>;

struct Vertex {
    @builtin(position) pos: vec4f,
    @location(0) @interpolate(flat) index: u32,
}

@vertex fn vs(@builtin(vertex_index) v: u32, @builtin(instance_index) i: u32) -> Vertex {
    let corners = array<vec2f,6>(vec2f(0,0), vec2f(1,0), vec2f(0,1),
                                 vec2f(0,1), vec2f(1,0), vec2f(1,1));
    let q = quads[i];
    let xy = mix(floor(q.bounds.xy), ceil(q.bounds.zw), corners[v]);
    let clip = xy * vec2f(2,-2) / q.params.xy + vec2f(-1,1);
    return Vertex(vec4f(clip,0,1),i);
}

fn area(p:vec2f, box:vec4f) -> f32 {
    let extent = clamp(min(p+0.5,box.zw) - max(p-0.5,box.xy), vec2f(0), vec2f(1));
    return extent.x * extent.y;
}

// The matrix maps the ellipse to a unit circle centered at zero.
// Intersect the ray from the focus through the sample with that circle.
fn radial(position: vec2f, focus: vec2f) -> f32 {
    let ray = position-focus;
    let c = dot(ray,ray);
    if c==0 { return 0; }
    let a = 1-dot(focus,focus);
    let b = dot(focus,ray);
    let disc = b*b+a*c;
    if disc<0 || (a<=0 && b>=0) { return -1; }
    let root = sqrt(disc);
    // Rationalize the difference for inward rays, including a rim focus.
    if b<0 { return c/(root-b); }
    return (b+root)/a;
}

fn shade(in: Vertex) -> vec4f {
    let q = quads[in.index];
    let p = in.pos.xy;
    let inv = mat2x2f(q.inverse.xy,q.inverse.zw);
    let local = inv*p + q.offset_radii.xy;
    let uv = (local - q.rect.xy) / (q.rect.zw-q.rect.xy);
    let paint=u32(q.params.z);
    let masked=(paint & 64u)!=0u;
    let r = select(q.offset_radii.zw,vec2f(0),masked);
    let halfSize = (q.rect.zw-q.rect.xy)*0.5;
    let delta = abs(local-(q.rect.xy+halfSize))-halfSize;
    let rounded = all(r>vec2f(0));
    let d = select(max(delta.x,delta.y), length(max(delta+r,vec2f(0))/max(r,vec2f(1e-20)))-1, rounded);
    let band = max(fwidth(d),1e-10);
    var coverage = area(p,q.clip);
    if q.params.w==0 {
        if d>0 || any(local>=q.rect.zw) || any(p<q.clip.xy) || any(p>=q.clip.zw) { discard; }
        coverage = 1;
    } else if !rounded && q.inverse.y==0 && q.inverse.z==0 {
        coverage = area(p,q.bounds);
    } else {
        coverage *= clamp(0.5-d/band,0,1);
    }
    if coverage<=0 { discard; }
    if masked {
        let xy=vec2i(floor(local-q.rect.xy+q.offset_radii.zw));
        coverage *= textureLoad(mask,xy,0).r;
    }
    let mode=paint & 7u;
    let clampSource=(paint & 8u)==0u;
    var color=q.color;
    if mode!=0u {
        let dim=vec2f(textureDimensions(pixels));
        var pos=mix(q.source.xy,q.source.zw,uv);
        if mode==4u || mode==7u {
            let offset=local-q.source.xy;
            var value: f32;
            if mode==7u {
                let position=offset*q.source.zw+vec2f(offset.y*q.color.z,0);
                value=radial(position,q.color.xy);
                if value<0 { return vec4f(0); }
                color=vec4f(q.color.a);
            } else {
                let direction=q.source.zw-q.source.xy;
                value=dot(offset,direction)/max(dot(direction,direction),1e-20);
            }
            let extend=(paint>>4u)&3u;
            var t=clamp(value,0,1);
            if extend==1u { t=fract(value); }
            if extend==2u { t=1.0-abs(2.0*fract(value*0.5)-1.0); }
            pos=vec2f(0.5+t*(dim.x-1),0.5);
        } else if clampSource {
            let halfStep=min(vec2f(0.5),(q.source.zw-q.source.xy)*0.5);
            pos=clamp(pos,q.source.xy+halfStep,q.source.zw-halfStep);
        }
        if mode==1u || mode==5u {
            var texel=textureLoad(pixels,vec2i(floor(pos)),0);
            if mode==5u { texel.a=1; }
            color *= texel;
        } else {
            var texel=textureSampleLevel(pixels,bilinear,pos/dim,0);
            if mode==6u { texel.a=1; }
            color *= select(texel,vec4f(texel.r),mode==3u);
        }
    }
    return color*coverage;
}

@fragment fn fs(in: Vertex) -> @location(0) vec4f {
    return shade(in);
}

@fragment fn min_color(in: Vertex) -> @location(0) vec4f {
    let source = shade(in);
    return source + (1.0 - source.a);
}
