Texture2D<float4> color : register(t0);
Texture2D<float> depth : register(t1);
SamplerState s : register(s0);
SamplerComparisonState cmp : register(s1);
float4 main(float4 pos : SV_Position) : SV_Target {
    float2 uv = pos.xy * 0.125;
    float a = color.SampleBias(s,uv,1.25).x;
    float b = depth.SampleCmp(cmp,uv,0.75,int2(1,0));
    float c = color.CalculateLevelOfDetail(s,uv);
    float d = color.CalculateLevelOfDetailUnclamped(s,uv);
    return float4(a,b,c,d);
}
