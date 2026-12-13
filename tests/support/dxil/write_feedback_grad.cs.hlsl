Texture2D<float4> tex : register(t0);
SamplerState samp : register(s0);
FeedbackTexture2D<SAMPLER_FEEDBACK_MIP_REGION_USED> fb : register(u0);
[numthreads(1, 1, 1)]
void main(uint3 i : SV_DispatchThreadID) {
    fb.WriteSamplerFeedbackGrad(tex, samp, (float2(i.xy) + 0.5f) / 16.0f, float2(0.125, 0), float2(0, 0.125));
}
