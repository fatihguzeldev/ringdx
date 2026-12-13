Texture2D<float4> tex : register(t0);
SamplerState samp : register(s0);
FeedbackTexture2D<SAMPLER_FEEDBACK_MIN_MIP> fb : register(u0);
struct Vertex { float4 position : SV_Position; float4 color : COLOR; };
[maxvertexcount(3)]
void main(triangle Vertex v[3], inout TriangleStream<Vertex> stream) {
    fb.WriteSamplerFeedbackGrad(tex, samp, float2(0.375, 0.875), float2(0.0625, 0), float2(0, 0.0625));
    [unroll] for (uint i = 0; i < 3; ++i) {
        Vertex outVertex = v[i];
        outVertex.color.b *= 0.25;
        stream.Append(outVertex);
    }
    stream.RestartStrip();
}
