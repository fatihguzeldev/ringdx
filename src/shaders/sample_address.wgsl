// Return -1 for a tap contributed by the sampler's border color.
fn address_texel(p:i32, n:i32, mode:u32)->i32 {
    if mode==1u {return ((p%n)+n)%n;}
    if mode==2u {
        let period=n*2;
        let v=((p%period)+period)%period;
        return min(v,period-1-v);
    }
    if mode==4u && (p<0 || p>=n) {return -1;}
    return clamp(p,0,n-1);
}
