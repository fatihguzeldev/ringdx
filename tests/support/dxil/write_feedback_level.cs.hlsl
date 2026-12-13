Texture2D<float4> tex : register(t0);
SamplerState samp : register(s0);
FeedbackTexture2D<SAMPLER_FEEDBACK_MIN_MIP> fb : register(u0);
[numthreads(1, 1, 1)]
void main(uint3 i : SV_DispatchThreadID) {
    fb.WriteSamplerFeedbackLevel(tex, samp, (float2(i.xy) + 0.5f) / 16.0f, 0.0f);
}
