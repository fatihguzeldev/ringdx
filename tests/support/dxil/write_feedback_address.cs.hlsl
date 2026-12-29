// dxc -T cs_6_5 -E main -Qstrip_debug -Qstrip_reflect -Fo write_feedback_address.cs.dxil write_feedback_address.cs.hlsl
Texture2D<float4> tex : register(t0);
SamplerState samp : register(s0);
FeedbackTexture2D<SAMPLER_FEEDBACK_MIN_MIP> fb : register(u0);
[numthreads(1, 1, 1)]
void main() {
    fb.WriteSamplerFeedbackLevel(tex, samp, float2(-0.34375, 0.125), 0.0f);
    fb.WriteSamplerFeedbackLevel(tex, samp, float2(1.34375, 0.375), 0.0f);
}
