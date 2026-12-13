Texture2DArray<uint4> color : register(t0);
Texture2D<float> depth : register(t1);
SamplerState s : register(s0);
SamplerComparisonState cmp : register(s1);
RWStructuredBuffer<uint4> result : register(u0);
[numthreads(4,1,1)]
void main(uint i : SV_GroupIndex) {
    uint mapped;
    uint4 a = color.GatherBlue(s,float3(.25,.25,1),int2(i,-1),mapped);
    float4 b = depth.GatherCmp(cmp,float2(.5,.5),.75);
    result[i] = uint4(a.x,a.y,asuint(b.w),CheckAccessFullyMapped(mapped));
}
