// This entry point is compiled only for planar video. The mask binding
// supplies Cb or interleaved CbCr and the extra texture supplies separate Cr.
@group(0) @binding(4) var cr_plane: texture_2d<f32>;

fn convert_ycbcr(luma:f32, chroma:vec2f, space:u32, low_quality:bool) -> vec3f {
    let studio = (space & 1u) == 0u;
    let y = select(luma,(luma*255.-16.)/219.,studio);
    let uv = (chroma*255.-128.) / select(255.,224.,studio);
    var weights = vec4f(1.402,-0.344136,-0.714136,1.772);
    if space>=10u {
        weights=vec4f(1.4746,-0.164553,-0.571353,1.8814);
    } else if space>=8u {
        weights=vec4f(1.5748,-0.187324,-0.468124,1.8556);
    }
    var rgb = vec3f(y+weights.x*uv.y,y+dot(weights.yz,uv),y+weights.w*uv.x);
    // LOW_QUALITY_PRIMARY_CONVERSION applies the primary transform directly
    // in nonlinear RGB. NONE leaves RGB in the original primaries.
    if low_quality && space>=10u {
        rgb = mat3x3f(1.660491,-0.12455,-0.018151,
                     -0.587641,1.1329,-0.100579,
                     -0.072850,-0.008350,1.118730)*rgb;
    } else if low_quality && (space==6u || space==7u) {
        rgb = mat3x3f(0.939542,0.017772,-0.001622,
                     0.050181,0.965793,-0.004370,
                     0.010277,0.016435,1.005992)*rgb;
    }
    return clamp(rgb,vec3f(0),vec3f(1));
}

// YUY2 stores two distinct luma samples in R and B of each pair.
// Filter on the logical pixel grid to interpolate across pair boundaries.
fn pair_y(index:i32,row:f32,dim:vec2u) -> f32 {
    let x = clamp(index,0,i32(dim.x)*2-1);
    let pair = textureSampleLevel(pixels,bilinear,vec2f(f32(x/2)+0.5,row)/vec2f(dim),0);
    return select(pair.r,pair.b,(x&1)!=0);
}

fn shade_planar(in:Vertex) -> vec4f {
    let q = quads[in.index];
    let p = in.pos.xy;
    let local = mat2x2f(q.inverse.xy,q.inverse.zw)*p + q.offset_radii.xy;
    let half_extent = (q.rect.zw-q.rect.xy)*0.5;
    let delta = abs(local-q.rect.xy-half_extent)-half_extent;
    let d = max(delta.x,delta.y);
    let band = max(fwidth(d),1e-10);
    var coverage = area(p,q.clip);
    if q.params.w==0 {
        if any(local<q.rect.xy) || any(local>=q.rect.zw) || any(p<q.clip.xy) || any(p>=q.clip.zw) {discard;}
        coverage=1;
    } else if q.inverse.y==0 && q.inverse.z==0 {
        coverage = area(p,q.bounds);
    } else {
        coverage *= clamp(0.5-d/band,0.,1.);
    }
    if coverage<=0. { discard; }
    let uv = (local - q.rect.xy) / (q.rect.zw-q.rect.xy);
    let half_step = min(vec2f(0.5),(q.source.zw-q.source.xy)*0.5);
    var pos=clamp(mix(q.source.xy,q.source.zw,uv),q.source.xy+half_step,q.source.zw-half_step);
    let space = u32(q.color.x);
    let dim = textureDimensions(pixels);
    let sub = textureDimensions(mask);
    if q.params.z==1. {pos = floor(pos)+0.5;}
    if q.color.z==2. {
        let ayuv=textureSampleLevel(pixels,bilinear,pos/vec2f(dim),0);
        return vec4f(convert_ycbcr(ayuv.b,ayuv.gr,space,q.color.y!=0.),1.)*(ayuv.a*coverage);
    }
    if q.color.z==3. {
        let index=i32(floor(pos.x-0.5));
        let y = mix(pair_y(index,pos.y,dim),pair_y(index+1,pos.y,dim),fract(pos.x-0.5));
        let center=select(0.5,0.,space==5u);
        let xy=vec2f((pos.x+center)*0.5,pos.y)/vec2f(dim);
        let uv_pair=textureSampleLevel(pixels,bilinear,xy,0).ga;
        return vec4f(convert_ycbcr(y,uv_pair,space,q.color.y!=0.),1.)*coverage;
    }
    let y=textureSampleLevel(pixels,bilinear,pos/vec2f(dim),0).r;
    // Subsampled left-sited chroma coincides with the first pixel in
    // each pair. X601 and vertical chroma use the center of the pair.
    let step = select(vec2f(1),vec2f(2),dim!=sub);
    let shift = select(0.,0.5,space!=5u && dim.x!=sub.x);
    let chroma_pos = (pos+vec2f(shift,0.))/(vec2f(sub)*step);
    var cbcr=textureSampleLevel(mask,bilinear,chroma_pos,0).rg;
    if q.color.z!=0. {cbcr.y=textureSampleLevel(cr_plane,bilinear,chroma_pos,0).r;}
    return vec4f(convert_ycbcr(y,cbcr,space,q.color.y!=0.),1.)*coverage;
}
@fragment fn planar(in:Vertex) -> @location(0) vec4f {
    return shade_planar(in);
}
@fragment fn planar_min(in:Vertex) -> @location(0) vec4f {
    let source = shade_planar(in);
    return source + (1.0 - source.a);
}
