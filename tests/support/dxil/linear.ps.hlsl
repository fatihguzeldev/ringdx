Texture2D<float4> source : register(t0);
SamplerState smp : register(s0);
cbuffer Params : register(b0) { float scale; };
float4 main(float4 pos : SV_Position, float2 uv : TEXCOORD0) : SV_Target {
    float4 color = source.SampleLevel(smp, uv, 0);
    return saturate(mad(color, scale, float4(0.125,0.125,0.125,0.0)));
}
