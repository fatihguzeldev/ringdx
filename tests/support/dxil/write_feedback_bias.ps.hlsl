Texture2D<float4> tex : register(t0);
SamplerState samp : register(s0);
FeedbackTexture2D<SAMPLER_FEEDBACK_MIP_REGION_USED> fb : register(u0);
float4 main(float4 p : SV_Position) : SV_Target {
    fb.WriteSamplerFeedbackBias(tex, samp, p.xy / 16.0f, 1.0f);
    return float4(0, 0, 0, 1);
}
