Texture2DArray<float4> tex : register(t0);
SamplerState samp : register(s0);
FeedbackTexture2DArray<SAMPLER_FEEDBACK_MIN_MIP> fb : register(u0);
[numthreads(1, 1, 1)]
void main(uint3 i : SV_DispatchThreadID) {
    fb.WriteSamplerFeedbackLevel(tex, samp, float3((float2(i.xy) + 0.5f) / 16.0f, i.z), 1.0f);
}
