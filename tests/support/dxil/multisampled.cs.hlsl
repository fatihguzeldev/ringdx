Texture2DMS<float4> color : register(t0);
Texture2DMSArray<float4,4> layers : register(t1);
RWStructuredBuffer<float4> results : register(u0);
[numthreads(4,1,1)]
void main(uint i : SV_GroupIndex) {
    uint w,h,n,l;
    layers.GetDimensions(w,h,l,n);
    float4 a = color.Load(int2(0,0), i);
    float4 b = layers.Load(int3(0,0,l-1), i);
    results[i] = float4(a.r,b.g,float(w+h),float(n));
    results[i+4] = float4(color.GetSamplePosition(i),layers.GetSamplePosition(i));
}
