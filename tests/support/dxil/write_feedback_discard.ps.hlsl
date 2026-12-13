Texture2D<float4> tex : register(t0);
SamplerState samp : register(s0);
FeedbackTexture2D<SAMPLER_FEEDBACK_MIN_MIP> fb : register(u0);
float4 main(float4 p : SV_Position) : SV_Target {
    fb.WriteSamplerFeedbackLevel(tex, samp, p.xy / 16.0f, 0);
    if (p.x > 8.0f) discard;
    fb.WriteSamplerFeedbackLevel(tex, samp, float2(0, 0), 0);
    return float4(0, 0, 0, 1);
}
