Texture2D<float4> source : register(t4);
SamplerState smp : register(s2);
float4 main() : SV_Target {
    uint status;
    float4 value = source.Sample(smp, float2(0.5f, 0.5f), int2(0, 0), 0.0f, status);
    value.w = CheckAccessFullyMapped(status) ? 1.0f : 0.0f;
    return value;
}
