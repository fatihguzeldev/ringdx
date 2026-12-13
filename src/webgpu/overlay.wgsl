const SPLIT_IMAGE = 4096u;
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

// Direct2D stop_image packs position, R, G, B and A as rows of f32 bits.
fn stop_value(index:u32, channel:u32, width:u32) -> f32 {
    let xy=vec2u(index%width, (index/width)*5u+channel);
    return bitcast<f32>(pack4x8unorm(textureLoad(pixels,xy,0)));
}

fn stop_color(index:u32, width:u32) -> vec4f {
    return vec4f(stop_value(index,1u,width),stop_value(index,2u,width),
                 stop_value(index,3u,width),stop_value(index,4u,width));
}

fn sample_stops(t:f32, dim:vec2u, paint:u32) -> vec4f {
    let count=dim.x*(dim.y/5u);
    // Find the first stop strictly after t so a tie selects its last color.
    var lo=0u;
    var hi=count;
    while lo<hi {
        let mid=(lo+hi)/2u;
        if stop_value(mid,0u,dim.x)<=t { lo=mid+1u; } else { hi=mid; }
    }
    let left=max(lo,1u)-1u;
    var c=stop_color(left,dim.x);
    if lo>0u && lo<count {
        let a=stop_value(left,0u,dim.x);
        let b=stop_value(lo,0u,dim.x);
        c=mix(c,stop_color(lo,dim.x),(t-a)/(b-a));
    }
    let alpha=clamp(c.a,0,1);
    var rgb=c.rgb;
    if (paint & 1024u)!=0u {
        if alpha==0 { return vec4f(0); }
        rgb/=alpha;
    }
    if (paint & 128u)!=0u {
        rgb=clamp(rgb,vec3f(0),vec3f(1));
        let high=1.055*pow(rgb,vec3f(1.0/2.4))-0.055;
        rgb=select(high,12.92*rgb,rgb<=vec3f(0.0031308));
    } else if (paint & 512u)!=0u {
        rgb=clamp(rgb,vec3f(0),vec3f(1));
        let high=pow((rgb+0.055)/1.055,vec3f(2.4));
        rgb=select(high,rgb/12.92,rgb<=vec3f(0.04045));
    }
    let value=vec4f(rgb*alpha,alpha);
    if (paint & 2048u)!=0u {
        // Binary16 has ten fraction bits and a minimum step of 2^-24.
        // Quantize in f32 so this path needs no optional shader capability.
        let bounded=clamp(value,vec4f(-65504),vec4f(65504));
        let exponent=bitcast<vec4u>(abs(bounded)) & vec4u(0x7f800000u);
        let step=bitcast<vec4f>(max(exponent,vec4u(113u<<23u))-vec4u(10u<<23u));
        return round(bounded/step)*step;
    }
    return clamp(value,vec4f(0),vec4f(1));
}

// Evaluate a shared edge from the same endpoint in both triangles. Negate
// only the final value and admit a point exactly on the edge just once.
fn edge(a: vec2f, b: vec2f, p: vec2f, mode: u32) -> vec2f {
    let forward = a.y > b.y || (a.y == b.y && a.x < b.x);
    let ab = select(a-b, b-a, forward);
    let ap = p-select(b,a,forward);
    let cross = ab.x*ap.y - ab.y*ap.x;
    let d = select(-cross, cross, forward);
    if d<0 || (d==0 && !forward) { return vec2f(d,0.); }
    if mode==1u { return vec2f(d, min(0.5+d/length(ab),1.)); }
    return vec2f(d,1.);
}

fn triangle(q: Quad, p: vec2f) -> vec4f {
    let a=q.rect.xy;
    let b=q.rect.zw;
    let c=q.inverse.xy;
    let modes=u32(q.params.w);
    let ab=edge(a,b,p,modes & 3u);
    let bc=edge(b,c,p,(modes >> 2u) & 3u);
    let ca=edge(c,a,p,(modes >> 4u) & 3u);
    let coverage=area(p,q.clip)*ab.y*bc.y*ca.y;
    if coverage<=0 { discard; }
    let w=max(vec3f(bc.x,ca.x,ab.x),vec3f(0));
    let color=(q.offset_radii*w.x + q.color*w.y + q.source*w.z)/(w.x+w.y+w.z);
    let alpha=clamp(color.a,0.,1.);
    return vec4f(color.rgb*alpha,alpha)*coverage;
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
    if q.params.z < 0 { return triangle(q,p); }
    var coverage = area(p,q.clip);
    if q.params.w==0 {
        if d>0 || any(local>=q.rect.zw) || any(p<q.clip.xy) || any(p>=q.clip.zw) { discard; }
        coverage = 1;
    } else if !rounded && q.inverse.y==0 && q.inverse.z==0 {
        coverage = area(p,q.bounds);
    } else {
        coverage *= clamp(0.5-d/band,0,1);
    }
    if masked {
        let xy=vec2i(floor(local-q.rect.xy+q.offset_radii.zw));
        coverage *= textureLoad(mask,xy,0).r;
    }
    if coverage<=0 { discard; }
    let mode=paint & 7u;
    let clampSource=(paint & 8u)==0u;
    var color=q.color;
    if (paint & SPLIT_IMAGE)!=0u {
        // Split images keep the outer antialiased edge. Interior tile
        // boundaries are half-open so every sample is shaded exactly once.
        if any((local<q.color.xy) & (q.color.xy>q.rect.xy)) ||
           any((local>=q.color.zw) & (q.color.zw<q.rect.zw)) { discard; }
        color=vec4f(1);
    }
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
            if dim.y>1 {
                return color*sample_stops(t,vec2u(dim),paint)*coverage;
            }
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
            if (paint & 256u)!=0u { texel=vec4f(texel.a); }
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
