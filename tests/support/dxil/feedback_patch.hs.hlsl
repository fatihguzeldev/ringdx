Texture2D<float4> tex : register(t0);
SamplerState samp : register(s0);
FeedbackTexture2D<SAMPLER_FEEDBACK_MIN_MIP> fb : register(u0);
struct Vertex { float4 position : SV_Position; float4 color : COLOR; };
struct Factors { float edge[3] : SV_TessFactor; float inner : SV_InsideTessFactor; };
Factors patchConstants(InputPatch<Vertex, 3> vertices) {
    Factors f = { {2, 2, 2}, 2 };
    fb.WriteSamplerFeedbackLevel(tex, samp, float2(0.625, 0.875), 0.0);
    return f;
}
[domain("tri")]
[partitioning("integer")]
[outputtopology("triangle_cw")]
[outputcontrolpoints(3)]
[patchconstantfunc("patchConstants")]
Vertex main(InputPatch<Vertex, 3> vertices, uint i : SV_OutputControlPointID) {
    float4 sample = tex.SampleLevel(samp, float2(0.5, 0.5), 0);
    Vertex v = vertices[i];
    v.color = sample;
    return v;
}
