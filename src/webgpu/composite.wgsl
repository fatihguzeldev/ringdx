struct LayerParams {
    source:vec4u,
    destination:vec4u,
    keys:vec4u,
    formats:vec4u,
    colors:array<vec4i,3>,
}
@group(0) @binding(0) var layer:texture_2d<f32>;
@group(0) @binding(1) var primary:texture_2d<f32>;
@group(0) @binding(2) var indices:texture_2d<u32>;
@group(0) @binding(3) var primary_indices:texture_2d<u32>;
@group(0) @binding(4) var ramp:texture_2d<u32>;
@group(0) @binding(5) var<uniform> params:LayerParams;

struct DisplayParams {
    target_size: vec4u,
    transform: vec4u,
    placement: vec4f,
    clip: vec4u,
    gamma: array<vec4u,256>,
}
@group(1) @binding(0) var<uniform> display: DisplayParams;

struct VideoParams {
    source: vec4u,
    destination: vec4u,
    extent_and_flags: vec4u,
    chroma_and_canvas: vec4u,
}
@group(0) @binding(6) var video_chroma: texture_2d<f32>;
@group(0) @binding(7) var<uniform> video: VideoParams;

@group(0) @binding(8) var video_luma_raw: texture_2d<u32>;
@group(0) @binding(9) var video_chroma_raw: texture_2d<u32>;

struct VideoCoordinates {
    luma: vec2i,
    chroma: vec2i,
    weight: vec2f,
}

fn video_coordinates(position: vec2f) -> VideoCoordinates {
    let destination = position * vec2f(video.extent_and_flags.xy) / vec2f(video.chroma_and_canvas.zw);
    let point = (destination - vec2f(bitcast<vec2i>(video.destination.xy))) / vec2f(video.destination.zw);
    if any(point < vec2f(0.0)) || any(point >= vec2f(1.0)) { discard; }
    let source = vec2f(video.source.xy) + point * vec2f(video.source.zw);
    var luma = min(vec2u(floor(source)), video.source.xy + video.source.zw - 1u);
    // Bob selects the matching line in each field pair.
    if (video.extent_and_flags.z & 16u) != 0u {
        luma.y = (luma.y & ~1u) | ((video.extent_and_flags.z >> 5u) & 1u);
    }
    let chroma = (source - 0.5 - bitcast<vec2f>(video.chroma_and_canvas.xy)) * 0.5;
    return VideoCoordinates(vec2i(luma), vec2i(floor(chroma)), fract(chroma));
}

fn video_color(luma: f32, chroma: vec2f) -> vec4f {
    let ten_bit = video.extent_and_flags.w != 0u;
    let packed_scale = select(255.0, 65535.0 / 64.0, ten_bit);
    let center = select(128.0, 512.0, ten_bit);
    let maximum = select(255.0, 1023.0, ten_bit);
    let luma_code = luma * packed_scale;
    let chroma_code = chroma * packed_scale - center;
    var y = luma_code / maximum;
    var cbcr = chroma_code / maximum;
    if (video.extent_and_flags.z & 5u) != 0u {
        let shift = select(1.0, 4.0, ten_bit);
        y = (luma_code - 16.0 * shift) / (219.0 * shift);
        cbcr = chroma_code / (224.0 * shift);
    }
    let bt709 = (video.extent_and_flags.z & 2u) != 0u;
    let coefficients = select(vec4f(1.402, -0.344136, -0.714136, 1.772),
                              vec4f(1.5748, -0.187324, -0.468124, 1.8556), bt709);
    let rgb = vec3f(y + coefficients.x * cbcr.y,
                    y + dot(coefficients.yz, cbcr),
                    y + coefficients.w * cbcr.x);
    return vec4f(rgb, 1.0);
}

fn video_chroma_samples(coordinates: VideoCoordinates, extent: vec2u) -> array<vec2i, 4> {
    let low = clamp(coordinates.chroma, vec2i(0), vec2i(extent) - 1);
    let high = clamp(coordinates.chroma + 1, vec2i(0), vec2i(extent) - 1);
    return array<vec2i, 4>(low, vec2i(high.x, low.y), vec2i(low.x, high.y), high);
}

fn video_bilinear(values: array<vec2f, 4>, weight: vec2f) -> vec2f {
    return mix(mix(values[0], values[1], weight.x), mix(values[2], values[3], weight.x), weight.y);
}

@fragment fn present_video(@builtin(position) position: vec4f) -> @location(0) vec4f {
    let coordinates = video_coordinates(position.xy);
    if (video.extent_and_flags.z & 8u) != 0u {
        return vec4f(textureLoad(layer, coordinates.luma, 0).rgb, 1.);
    }
    let samples = video_chroma_samples(coordinates, textureDimensions(video_chroma));
    let chroma = array<vec2f, 4>(textureLoad(video_chroma, samples[0], 0).rg,
                                textureLoad(video_chroma, samples[1], 0).rg,
                                textureLoad(video_chroma, samples[2], 0).rg,
                                textureLoad(video_chroma, samples[3], 0).rg);
    return video_color(textureLoad(layer, coordinates.luma, 0).r, video_bilinear(chroma, coordinates.weight));
}

@fragment fn present_video_raw(@builtin(position) position: vec4f) -> @location(0) vec4f {
    let coordinates = video_coordinates(position.xy);
    let samples = video_chroma_samples(coordinates, textureDimensions(video_chroma_raw));
    let chroma = array<vec2f, 4>(vec2f(textureLoad(video_chroma_raw, samples[0], 0).rg),
                                vec2f(textureLoad(video_chroma_raw, samples[1], 0).rg),
                                vec2f(textureLoad(video_chroma_raw, samples[2], 0).rg),
                                vec2f(textureLoad(video_chroma_raw, samples[3], 0).rg));
    let luma = f32(textureLoad(video_luma_raw, coordinates.luma, 0).r);
    return video_color(luma / 65535.0, video_bilinear(chroma, coordinates.weight) / 65535.0);
}

fn display_coordinates(uv: vec2f, rotation: u32) -> vec2f {
    switch rotation {
        case 2u: { return vec2f(uv.y, 1.0 - uv.x); }
        case 3u: { return 1.0 - uv; }
        case 4u: { return vec2f(1.0 - uv.y, uv.x); }
        default: { return uv; }
    }
}

@fragment fn present_display(@builtin(position) position: vec4f) -> @location(0) vec4f {
    if display.clip.z != 0u {
        let pixel = vec2u(position.xy);
        if any(pixel < display.clip.xy) || any(pixel >= display.clip.zw) {
            return vec4f(0.0, 0.0, 0.0, 1.0);
        }
    }
    let dimensions = textureDimensions(layer);
    let source_size = select(display.target_size.zw, dimensions, display.target_size.zw == vec2u(0));
    if any(display.placement.xy == vec2f(0.0)) { discard; }
    let normalized = (position.xy - display.placement.zw) / display.placement.xy / vec2f(display.target_size.xy);
    if any(normalized < vec2f(0.0)) || any(normalized >= vec2f(1.0)) { discard; }
    let coord = display_coordinates(normalized, display.transform.x);
    let pixel = min(vec2u(floor(coord * vec2f(source_size))), source_size - 1u);
    let source = textureLoad(layer, vec2i(pixel), 0);
    var color = source.rgb;
    let premultiplied_conversion = display.transform.w == 1u
        && (display.transform.y != 0u || display.transform.z != 0u);
    if premultiplied_conversion {
        color = select(vec3f(0.0), color / max(source.a, 1e-15), source.a != 0.0);
    }
    if display.transform.y == 1u {
        let linear = abs(color);
        color = sign(color) * select(1.055 * pow(linear, vec3f(1.0 / 2.4)) - vec3f(0.055),
                       linear * 12.92, linear <= vec3f(0.0031308));
    } else if display.transform.y == 2u {
        color = (color * 1023.0 - vec3f(384.0)) / 510.0;
    }
    if display.transform.z != 0u {
        let index = vec3u(round(clamp(color, vec3f(0.0), vec3f(1.0)) * 255.0));
        color = vec3f(vec3u(display.gamma[index.r].r, display.gamma[index.g].g, display.gamma[index.b].b)) / 65535.0;
    }
    if display.transform.w == 2u || premultiplied_conversion { color *= source.a; }
    return vec4f(color, select(source.a, 1.0, display.transform.w == 3u));
}

@vertex fn screen(@builtin(vertex_index) id:u32)->@builtin(position) vec4f {
    let uv=vec2f(f32((id<<1u)&2u),f32(id&2u));
    return vec4f(2.*uv-1.,0.,1.);
}
fn native(c:vec4u, f:u32, index:u32)->u32 {
    if f==1u {return index;}
    if f==2u || f==3u {
        let green=select(31u,63u,f==3u);
        let q=(c.rgb*vec3u(31u,green,31u)+vec3u(127u))/255u;
        let x = select(0u, (index & 128u) << 8u, f==2u);
        return x|(q.r<<select(10u,11u,f==3u))|(q.g<<5u)|q.b;
    }
    let rgb=(c.r<<16u)|(c.g<<8u)|c.b;
    if f==6u {return (index<<24u)|rgb;}
    return select(rgb,(c.a<<24u)|rgb,f==5u);
}
fn source_at(xy:vec2u)->vec2i {
    return vec2i(params.source.xy+(xy-params.destination.xy)*params.source.zw/params.destination.zw);
}
@fragment fn keyed_blit(@builtin(position) pos:vec4f)->@location(0) vec4f {
    let pixel=textureLoad(layer,source_at(vec2u(pos.xy)),0);
    let word=native(vec4u(round(pixel*255.)),5u,0u);
    if word>=params.keys.x && word<=params.keys.y { discard; }
    return pixel;
}
fn with_plane(f:u32)->bool {
    return f==1u || f==2u || f==6u;
}
fn unpack_native(word:u32, f:u32)->vec4f {
    if f==2u || f==3u {
        let green=select(31u,63u,f==3u);
        let rgb=vec3u((word>>select(10u,11u,f==3u))&31u,(word>>5u)&green,word&31u);
        return vec4f(vec3f(rgb)/vec3f(31.,f32(green),31.),1.);
    }
    let channels=vec4u(word>>16u,word>>8u,word,select(255u,word>>24u,f==5u));
    return vec4f(channels&vec4u(255u))/255.;
}
fn rop3(table:u32,pattern:u32,src:u32,dst:u32)->u32 {
    if table==0xccu {return src;}
    if table==0xf0u {return pattern;}
    var result=0u;
    for (var i=0u;i<8u;i++) {
        if (table & (1u<<i)) != 0u {
            result |= select(~pattern,pattern,(i&4u)!=0u)
                     & select(~src,src,(i&2u)!=0u)
                     & select(~dst,dst,(i&1u)!=0u);
        }
    }
    return result;
}
fn native_word(xy:vec2u)->u32 {
    let op=bitcast<vec4u>(params.colors[0]);
    let snapshot=bitcast<vec4u>(params.colors[1]);
    let sf=params.formats.x;
    let df=params.formats.y;
    var old=0u;
    if snapshot.z!=0u {
        let point=vec2i(xy-snapshot.xy);
        var index=0u;
        if with_plane(df) {index=textureLoad(primary_indices,point,0).r;}
        old=native(vec4u(round(textureLoad(primary,point,0)*255.)),df,index);
        if params.formats.w!=0u && (old<params.keys.z || old>params.keys.w) {discard;}
    }
    var src=0u;
    if sf!=0u {
        let local=vec2u(source_at(xy))-params.source.xy;
        let uv=vec2i(params.source.xy+select(local,params.source.zw-1u-local,op.xy!=vec2u(0u)));
        var index=0u;
        if with_plane(sf) {index=textureLoad(indices,uv,0).r;}
        // Indexed keys compare the stored index, even for duplicate palette colors.
        if sf==1u && params.formats.z!=0u && index>=params.keys.x && index<=params.keys.y {discard;}
        let c=vec4u(round(textureLoad(layer,uv,0)*255.));
        src=native(c,sf,index);
        if params.formats.z!=0u && src>=params.keys.x && src<=params.keys.y {discard;}
        if sf!=df {src=native(c,df,0u);}
    }
    return rop3(op.z,op.w,src,old);
}
@fragment fn native_blit(@builtin(position) pos:vec4f)->@location(0) vec4f {
    return unpack_native(native_word(vec2u(pos.xy)),params.formats.y);
}
struct NativeOutput {
    @location(0) color:vec4f,
    @location(1) unused:u32,
}
@fragment fn native_blit_x(@builtin(position) pos:vec4f)->NativeOutput {
    let word=native_word(vec2u(pos.xy));
    let df=params.formats.y;
    return NativeOutput(unpack_native(word,df),select(word>>24u,(word>>8u)&128u,df==2u));
}
@fragment fn compose(@builtin(position) pos:vec4f)->@location(0) vec4f {
    let xy=vec2u(pos.xy);
    let uv=source_at(xy);
    let c=vec4u(round(textureLoad(layer,vec2i(uv),0)*255.));
    if params.formats.z!=0u {
        var index=0u;
        if with_plane(params.formats.x) {index=textureLoad(indices,vec2i(uv),0).r;}
        let n=native(c,params.formats.x,index);
        if n>=params.keys.x && n<=params.keys.y {discard;}
    }
    if params.formats.w!=0u {
        let p=vec4u(round(textureLoad(primary,vec2i(xy),0)*255.));
        var index=0u;
        if with_plane(params.formats.y) {index=textureLoad(primary_indices,vec2i(xy),0).r;}
        let n=native(p,params.formats.y,index);
        if n<params.keys.z || n>params.keys.w {discard;}
    }
    let rgb=vec4i(vec3i(c.rgb),1);
    let adjusted=clamp((vec3i(dot(rgb,params.colors[0]),dot(rgb,params.colors[1]),dot(rgb,params.colors[2]))+vec3i(2048))>>vec3u(12u),vec3i(0),vec3i(255));
    let r=textureLoad(ramp,vec2i(adjusted.r,0),0).r;
    let g=textureLoad(ramp,vec2i(adjusted.g,0),0).g;
    let b=textureLoad(ramp,vec2i(adjusted.b,0),0).b;
    return vec4f(vec3f(vec3u(r,g,b))/255.,1.);
}

@fragment fn stretch_rect(@builtin(position) position: vec4f) -> @location(0) vec4f {
    let coord = vec2f(bitcast<vec2i>(params.source.xy)) + (position.xy - vec2f(bitcast<vec2i>(params.destination.xy)))
        * vec2f(params.source.zw) / vec2f(params.destination.zw);
    let origin = bitcast<vec2i>(params.source.xy);
    let lo = max(origin, vec2i(0));
    let hi = min(bitcast<vec2i>(params.source.xy + params.source.zw) - 1, vec2i(textureDimensions(layer)) - 1);
    var value: vec4f;
    if params.formats.x == 0u {
        value = textureLoad(layer, clamp(vec2i(floor(coord)), lo, hi), 0);
    } else {
        let base = vec2i(floor(coord - 0.5));
        let weight = fract(coord - 0.5);
        let a = clamp(base, lo, hi);
        let b = clamp(base + 1, lo, hi);
        value = mix(mix(textureLoad(layer, a, 0), textureLoad(layer, vec2i(b.x, a.y), 0), weight.x),
                    mix(textureLoad(layer, vec2i(a.x, b.y), 0), textureLoad(layer, b, 0), weight.x), weight.y);
    }
    if params.formats.z != 0u {
        let levels = vec3f(31., f32((1u << params.formats.z) - 1u), 31.);
        value = vec4f(round(value.rgb * levels) / levels, value.a);
    }
    return vec4f(value.rgb, select(1., value.a, params.formats.y != 0u));
}

@fragment fn copy_display(@builtin(position) position: vec4f) -> @location(0) vec4f {
    let source_size = textureDimensions(layer);
    let target_size = vec2u(params.colors[0].xy);
    let coord = display_coordinates(position.xy / vec2f(target_size), params.keys.z);
    let pixel = min(vec2u(floor(coord * vec2f(source_size))), source_size - 1u);
    var value = textureLoad(layer, vec2i(pixel), 0);
    if params.formats.z != 0u {
        let levels = vec3f(31., f32((1u << params.formats.z) - 1u), 31.);
        value = vec4f(round(value.rgb * levels) / levels, value.a);
    }
    return vec4f(value.rgb, select(1., value.a, params.formats.y != 0u));
}
