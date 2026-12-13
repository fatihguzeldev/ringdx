Texture2DArray<float> color : register(t0);
Texture2D<float> depth : register(t1);
SamplerState s : register(s0);
SamplerComparisonState cmp : register(s1);
RWStructuredBuffer<float4> result : register(u0);
[numthreads(1,1,1)]
void main(uint i : SV_GroupIndex) {
    uint mapped;
    float a = color.SampleGrad(s,float3(.125,.25,1),float2(0.5,0),float2(0,.5),int2(1,0),.5,mapped);
    float b = depth.SampleCmpLevelZero(cmp,float2(.5,.5),.75);
    result[i] = float4(a,b,CheckAccessFullyMapped(mapped),1);
}
