Texture2D<float4> tex : register(t0);
SamplerState samp : register(s0);
FeedbackTexture2D<SAMPLER_FEEDBACK_MIN_MIP> fb : register(u0);
struct Vertex { float4 position : SV_Position; float4 color : COLOR; };
Vertex main(uint i : SV_VertexID) {
    fb.WriteSamplerFeedbackLevel(tex, samp, float2(0.125, 0.875), 0.0);
    Vertex v;
    v.position = float4(i == 1 ? 3.0 : -1.0, i == 2 ? -3.0 : 1.0, 0.5, 1);
    v.color = float4(0.25, 0.5, 1, 1);
    return v;
}
