Texture2D<float4> tex : register(t0);
SamplerState samp : register(s0);
FeedbackTexture2D<SAMPLER_FEEDBACK_MIN_MIP> fb : register(u0);
[numthreads(1, 1, 1)]
void main() {
    fb.WriteSamplerFeedbackGrad(tex, samp, float2(1, 0.5), float2(0.5, 0), float2(0, 0.0625));
}
