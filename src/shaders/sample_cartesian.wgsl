fn texel_KIND(t:texture_DIM<f32>,p:VECDi,n:VECDi,level:u32,a:vec4u,border:vec4f)->vec4f {
    let at=ADDRESS;
    if any(at<VECDi(0)) {return border;}
    return textureLoad(t,at,i32(level));
}
fn level_KIND(t:texture_DIM<f32>,uv:VECDf,level:u32,linear:bool,c:SamplingParams)->vec4f {
    let n=VECDi(textureDimensions(t,i32(level)));
    let xy=uv*VECDf(n);
    let border=unpack4x8unorm(c.args.z);
    if !linear {return texel_KIND(t,VECDi(floor(xy)),n,level,c.address,border);}
    let p=xy-VECDf(0.5);
    let base=VECDi(floor(p));
    let f=fract(p);
    var result=vec4f(0);
    for(var i=0u;i<TAPS;i++) {
        let corner=CORNER;
        let w=select(VECDf(1)-f,f,corner!=VECDu(0));
        result+=texel_KIND(t,base+VECDi(corner),n,level,c.address,border)*(WEIGHT);
    }
    return result;
}
fn read_KIND(t:texture_DIM<f32>,s:sampler,raw:VECDf,dx:VECDf,dy:VECDf,bias:f32,has_level:bool,c:SamplingParams)->vec4f {
    let axes=c.address.AXES;
    let mirror=axes==VECDu(5);
    let uv=select(raw,abs(raw),mirror);
    let sign_vec=select(VECDf(1),sign(raw),mirror);
    let b=bias+bitcast<f32>(c.args.x);
    let flags=c.address.w;
    if !any(axes==VECDu(4)) && (flags&16u)==0u {
        if has_level {return textureSampleLevel(t,s,uv,b);}
        let scale=exp2(clamp(b,-32.,32.));
        return textureSampleGrad(t,s,uv,dx*sign_vec*scale,dy*sign_vec*scale);
    }
    let size=VECDf(textureDimensions(t,0));
    let sx=length(dx*size); let sy=length(dy*size);
    let major=max(sx,sy); let minor=min(sx,sy);
    let axis=select(dy,dx,sx>=sy)*sign_vec;
    let anisotropy=select(max(1u,c.args.w),1u,has_level);
    let taps=u32(clamp(ceil(major/max(minor,1e-15)),1.,f32(anisotropy)));
    let lod=select(log2(max(major/f32(taps),1e-15))+b,b,has_level);
    let last=textureNumLevels(t)-1u; let first=min(c.args.y,last);
    let selected=clamp(lod,f32(first),select(f32(first),f32(last),(flags&8u)!=0u));
    let trilinear=(flags&4u)!=0u;
    let low=u32(select(floor(selected+.5),floor(selected),trilinear));
    let high=min(low+1u,last);
    let linear=select((flags&2u)!=0u,(flags&1u)!=0u,lod<=0.);
    var value=vec4f(0);
    for(var i=0u;i<taps;i++){
        let q=uv+((f32(i)+.5)/f32(taps)-.5)*axis;
        let a=level_KIND(t,q,low,linear,c);
        if trilinear && high!=low {value+=mix(a,level_KIND(t,q,high,linear,c),fract(selected));}
        else {value+=a;}
    }
    return value/f32(taps);
}
