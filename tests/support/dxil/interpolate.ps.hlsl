float4 main(float4 p : SV_Position, float2 uv : TEXCOORD) : SV_Target {
    float2 dx = float2(ddx_coarse(uv.x), ddx_fine(uv.y));
    float2 dy = float2(ddy_coarse(uv.x), ddy_fine(uv.y));
    float2 center = EvaluateAttributeCentroid(uv);
    float2 sampleValue = EvaluateAttributeAtSample(uv, 1);
    float2 offset = EvaluateAttributeSnapped(uv, int2(-4, 3));
    return float4(dx + dy, center + sampleValue + offset);
}
