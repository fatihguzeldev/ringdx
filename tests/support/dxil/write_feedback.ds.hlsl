Texture2D<float4> tex : register(t0);
SamplerState samp : register(s0);
FeedbackTexture2D<SAMPLER_FEEDBACK_MIN_MIP> fb : register(u0);
struct Vertex { float4 position : SV_Position; float4 color : COLOR; };
struct Factors { float edge[3] : SV_TessFactor; float inner : SV_InsideTessFactor; };
[domain("tri")]
Vertex main(Factors f, float3 uvw : SV_DomainLocation, const OutputPatch<Vertex, 3> p) {
    fb.WriteSamplerFeedbackGrad(tex, samp, float2(0.875, 0.875), float2(0.0625, 0), float2(0, 0.0625));
    Vertex v;
    v.position = p[0].position * uvw.x + p[1].position * uvw.y + p[2].position * uvw.z;
    v.color = p[0].color;
    v.color.r /= f.inner;
    return v;
}
