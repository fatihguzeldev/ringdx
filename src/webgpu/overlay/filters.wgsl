// Wire layout in packing.rs. Coordinates are in image space, including negative
// origins on expanded filters. A request may cover just part of each input.
@group(0) @binding(0) var<storage,read> d: array<f32>;
@group(0) @binding(1) var first: texture_2d<f32>;
@group(0) @binding(2) var second: texture_2d<f32>;
@group(0) @binding(3) var bilinear: sampler;
@group(0) @binding(4) var lookup: texture_3d<u32>;
@vertex fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
    let p = vec2f(f32((i << 1) & 2u), f32(i & 2u));
    return vec4f(p * 2. - 1., 0., 1.);
}
fn pair(i:u32)->vec2f {return vec2f(d[i],d[i+1]);}
fn four(i:u32)->vec4f {return vec4f(pair(i),pair(i+2));}
fn straight(c: vec4f)->vec4f {return vec4f(select(vec3f(0.), c.rgb/c.a, c.a!=0.), c.a);}
fn premul(c: vec4f)->vec4f {return vec4f(c.rgb*c.a,c.a);}
fn inside(p:vec2f,r:vec4f)->bool {return all(p>=r.xy) && all(p<r.zw);}
fn pixel(p:vec2f,mode:u32,hard:bool)->vec4f {
    let r=four(4);
    let size=pair(12);
    let xy=(p-r.xy)/(r.zw-r.xy);
    let q=xy*size;
    var c=vec4f(0.);
    if mode==0 {
        let coord=vec2i(clamp(floor(q),vec2f(0.),size-1.));
        c=textureLoad(first,coord,0);
    } else {
        let texel=clamp(q,vec2f(0.5),size-0.5);
        c=textureSampleLevel(first,bilinear,texel/vec2f(textureDimensions(first)),0.);
    }
    if d[2]>0. {c.a=1.;}
    if !hard {
        if mode==0 {return select(vec4f(0.),c,inside(p,r));}
        let k=saturate(min(q,size-q)+0.5);
        c*=k.x*k.y;
    }
    return c;
}
fn cubic_weights(t:f32,sharpness:f32)->vec4f {
    let a=0.5+sharpness*0.5;
    let u=1.-t;
    let w0=-a*t*u*u;
    let w3=-a*t*t*u;
    return vec4f(w0,1.-(3.-a)*t*t+(2.-a)*t*t*t,1.-(3.-a)*u*u+(2.-a)*u*u*u,w3);
}
fn resample(p:vec2f,mode:u32,hard:bool,sharpness:f32)->vec4f {
    if mode!=2 && mode!=5 {return pixel(p,mode,hard);}
    let r=four(4);
    let stride=(r.zw-r.xy)/pair(12);
    let q=(p-r.xy)/stride-0.5;
    let origin=r.xy+(floor(q)-0.5)*stride;
    let wx=cubic_weights(fract(q.x),sharpness);
    let wy=cubic_weights(fract(q.y),sharpness);
    var sum=vec4f(0.);
    for(var j=0u;j<4;j++) {
        for(var i=0u;i<4;i++) {
            sum+=wx[i]*wy[j]*pixel(origin+vec2f(f32(i),f32(j))*stride,0,hard);
        }
    }
    return sum;
}
fn affine(p:vec2f,b:u32)->vec4f {
    let x=pair(b);
    let y=pair(b+2);
    let q=p.x*x+p.y*y+pair(b+4);
    let mode=u32(d[b+6]);
    let hard=d[b+7]>0.;
    if mode==3 || mode==4 {
        let n=select(vec2u(2),vec2u(clamp(ceil(vec2f(length(x),length(y))),vec2f(1.),vec2f(8.))),mode==4);
        var sum=vec4f(0.);
        for(var j=0u;j<n.y;j++) {
            for(var i=0u;i<n.x;i++) {
                let t=(vec2f(f32(i),f32(j))+0.5)/vec2f(n)-0.5;
                sum+=pixel(q+x*t.x+y*t.y,1,hard);
            }
        }
        return sum/f32(n.x*n.y);
    }
    return resample(q,mode,hard,d[b+8]);
}
fn other(p:vec2f)->vec4f {
    let r=four(8);
    if !inside(p,r) {return vec4f(0.);}
    let size=pair(14);
    let texel=clamp((p-r.xy)/(r.zw-r.xy)*size,vec2f(0.5),size-0.5);
    var color=textureSampleLevel(second,bilinear,texel/vec2f(textureDimensions(second)),0.);
    if d[3]>0. {color.a=1.;}
    return color;
}
fn composite(a:vec4f,b:vec4f,mode:u32,p:vec2f)->vec4f {
    switch mode {
        case 0: {return b+a*(1.-b.a);}
        case 1: {return a+b*(1.-a.a);}
        case 2: {return b*a.a;}
        case 3: {return a*b.a;}
        case 4: {return b*(1.-a.a);}
        case 5: {return a*(1.-b.a);}
        case 6: {return b*a.a+a*(1.-b.a);}
        case 7: {return a*b.a+b*(1.-a.a);}
        case 8: {return b*(1.-a.a)+a*(1.-b.a);}
        case 9: {return a+b;}
        case 10: {return b;}
        case 11: {return select(a,b,inside(p,four(8)));}
        default: {return vec4f(mix(a.rgb,a.aaa-a.rgb,b.a),a.a);}
    }
}
fn lum(x:vec3f)->f32 {return dot(x,vec3f(0.3,0.59,0.11));}
fn span3(x:vec3f)->f32 {return max(x.r,max(x.g,x.b))-min(x.r,min(x.g,x.b));}
fn set_sat(x:vec3f,s:f32)->vec3f {
    return (x-min(x.r,min(x.g,x.b)))*s/max(span3(x),0.000001);
}
fn set_lum(x:vec3f,l:f32)->vec3f {
    var c=x+(l-lum(x));
    let low=min(c.r,min(c.g,c.b));
    let high=max(c.r,max(c.g,c.b));
    if low<0. {c=l+(c-l)*l/(l-low);}
    if high>1. {c=l+(c-l)*(1.-l)/(high-l);}
    return c;
}
fn dodge(a:vec3f,b:vec3f)->vec3f {return min(vec3f(1.),a/max(1.-b,vec3f(0.000001)));}
fn burn(a:vec3f,b:vec3f)->vec3f {return 1.-dodge(1.-a,1.-b);}
fn hard_light(a:vec3f,b:vec3f)->vec3f {return select(2.*a*b,1.-2.*(1.-a)*(1.-b),b>vec3f(0.5));}
fn blend(a:vec3f,b:vec3f,mode:u32)->vec3f {
    switch mode {
        case 0: {return a*b;}
        case 1: {return a+b-a*b;}
        case 2: {return min(a,b);}
        case 3: {return max(a,b);}
        case 5: {return burn(a,b);}
        case 6: {return saturate(a+b-1.);}
        case 7: {return select(a,b,lum(a)>lum(b));}
        case 8: {return select(a,b,lum(a)<lum(b));}
        case 9: {return dodge(a,b);}
        case 10: {return saturate(a+b);}
        case 11: {return hard_light(b,a);}
        case 12: {
            let f=select(((16.*a-12.)*a+4.)*a,sqrt(max(a,vec3f(0.))),a>vec3f(0.25));
            return select(a-(1.-2.*b)*a*(1.-a),a+(2.*b-1.)*(f-a),b>vec3f(0.5));
        }
        case 13: {return hard_light(a,b);}
        case 14: {return select(burn(a,2.*b),dodge(a,2.*b-1.),b>vec3f(0.5));}
        case 15: {return saturate(a+2.*b-1.);}
        case 16: {return select(min(a,2.*b),max(a,2.*b-1.),b>vec3f(0.5));}
        case 17: {return step(vec3f(1.),a+b);}
        case 18: {return abs(a-b);}
        case 19: {return a+b-2.*a*b;}
        case 20: {return set_lum(set_sat(b,span3(a)),lum(a));}
        case 21: {return set_lum(set_sat(a,span3(b)),lum(a));}
        case 22: {return set_lum(b,lum(a));}
        case 23: {return set_lum(a,lum(b));}
        case 24: {return saturate(a-b);}
        default: {return saturate(a/max(b,vec3f(0.000001)));}
    }
}
fn blended(x:vec4f,y:vec4f,mode:u32,p:vec2f)->vec4f {
    if mode==4 {
        let threshold=fract(52.982*fract(dot(floor(p),vec2f(0.06711056,0.00583715))));
        return select(x,vec4f(straight(y).rgb,1.),threshold<y.a);
    }
    let rgb=blend(straight(x).rgb,straight(y).rgb,mode);
    return vec4f(rgb,1.)*x.a*y.a+x*(1.-y.a)+y*(1.-x.a);
}
fn curves(base:u32,c:vec4f)->vec4f {
    var out=c;
    var i=base+1;
    for(var k=0u;k<4;k++) {
        let kind=u32(d[i]);
        i+=1;
        let x=c[k];
        if kind==1 {out[k]=x*d[i]+d[i+1];i+=2;}
        if kind==2 {out[k]=d[i]*pow(max(x,0.),d[i+1])+d[i+2];i+=3;}
        if kind>=3 {
            let n=u32(d[i]);i+=1;
            let t=saturate(x)*f32(select(n-1,n,kind==4));
            let j=min(u32(t),n-1);
            out[k]=mix(d[i+j],d[i+min(j+1,n-1)],select(fract(t),0.,kind==4));
            i+=n;
        }
    }
    return select(out,saturate(out),d[base]>0.);
}
fn cube(base:u32,c:vec4f,external_table:bool)->vec4f {
    let alpha=d[base]>0.;
    var rgb=saturate(select(c,straight(c),alpha).rgb);
    var size:vec3u;
    if external_table {
        // Direct2D tables vary blue first. ICC cubes vary red first.
        size=textureDimensions(lookup);
        rgb=rgb.bgr;
    } else {
        size=vec3u(u32(d[base+1]));
    }
    let q=rgb*vec3f(size-vec3u(1));
    var result=vec3f(0.);
    for(var k=0u;k<8;k++){
        let bit=vec3u(k,k>>1,k>>2)&vec3u(1);
        let w=select(1.-fract(q),fract(q),bit!=vec3u(0));
        let a=min(vec3u(q)+bit,size-vec3u(1));
        var color:vec4f;
        if external_table {
            color=bitcast<vec4f>(textureLoad(lookup,vec3i(a),0));
        } else {
            color=four(base+2+4*(a.x+size.x*(a.y+size.y*a.z)));
        }
        result+=w.x*w.y*w.z*color.rgb;
    }
    return vec4f(result*select(1.,c.a,alpha),c.a);
}
fn border(t:f32,mode:f32)->f32 {
    if mode==1. {return fract(t);}
    if mode==2. {return 1.-abs(fract(t*0.5)*2.-1.);}
    return saturate(t);
}
fn gaussian(p:vec2f,base:u32,end:u32)->vec4f {
    let dir=select(vec2f(1.,0.),vec2f(0.,1.),d[base]>0.);
    let hard=d[base+1]>0.;
    let start=base+7;
    var sum=pixel(p,1,hard)*d[start];
    for(var i=start+1;i<end;i++) {
        let offset=dir*f32(i-start);
        sum+=(pixel(p-offset,1,hard)+pixel(p+offset,1,hard))*d[i];
    }
    if d[base+2]>0. {return sum.a*premul(four(base+3));}
    return sum;
}
fn convolve(p:vec2f,base:u32)->vec4f {
    let size=pair(base);
    let unit=pair(base+2);
    let offset=pair(base+4);
    let mode=u32(d[base+8]);
    let hard=d[base+10]>0.;
    var sum=vec4f(0.);
    for(var k=0u;k<u32(size.x*size.y);k++) {
        let v=vec2f(f32(k%u32(size.x)),f32(k/u32(size.x)));
        let q=p+(v-(size-1.)*0.5+offset)*unit;
        sum+=resample(q,mode,hard,0.)*d[base+12+k];
    }
    sum=sum/d[base+6]+d[base+7];
    if d[base+9]>0. {sum.a=pixel(p,1,hard).a;}
    return select(sum,saturate(sum),d[base+11]>0.);
}
@fragment fn fs(@builtin(position) pos:vec4f)->@location(0) vec4f {
    let p=pos.xy+pair(0);
    var c=pixel(p,1,false);
    var i=16u;
    while i<arrayLength(&d) {
        let op=u32(d[i]);
        let end=u32(d[i+1]);
        if end<=i || end>arrayLength(&d) {break;}
        let b=i+2;
        i=end;
        switch op {
            case 1: {c*=d[b];}
            case 2: {c=vec4f(mix(vec3f(dot(c.rgb,vec3f(0.2126,0.7152,0.0722))),c.rgb,d[b]),c.a);}
            case 3: {c=premul(c);}
            case 4: {c=straight(c);}
            case 5: {
                let x=select(c,straight(c),d[b]>0.);
                c=x.r*four(b+2)+x.g*four(b+6)+x.b*four(b+10)+x.a*four(b+14)+four(b+18);
                if d[b+1]>0. {c=saturate(c);}
                if d[b]>0. {c=premul(c);}
            }
            case 6: {c=curves(b,c);}
            case 7,17: {c=cube(b,c,op==17u);}
            case 8: {
                let y=other(p);
                c=d[b]*c*y+d[b+1]*c+d[b+2]*y+d[b+3];
                if d[b+4]>0. {c=saturate(c);}
            }
            case 9: {c=blended(c,other(p),u32(d[b]),p);}
            case 10: {c=composite(c,other(p),u32(d[b]),p);}
            case 11: {c=affine(p,b);}
            case 12: {
                let r=four(4);
                let t=(p-r.xy)/(r.zw-r.xy);
                c=pixel(mix(r.xy,r.zw,vec2f(border(t.x,d[b]),border(t.y,d[b+1]))),1,true);
            }
            case 13: {
                let r=four(b);
                let t=fract((p-r.xy)/(r.zw-r.xy));
                c=pixel(mix(r.xy,r.zw,t),1,false);
            }
            case 14: {if !inside(p,four(b)) {c=vec4f(0.);}}
            case 15: {c=gaussian(p,b,end);}
            case 16: {c=convolve(p,b);}
            default: {return vec4f(0.);}
        }
    }
    return c;
}
