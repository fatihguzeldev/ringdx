RWTexture2D<uint> totals : register(u0);
RWStructuredBuffer<uint> records : register(u1);
struct Vertex { float4 position : SV_Position; float4 color : COLOR; };
[maxvertexcount(3)]
void main(triangle Vertex v[3], uint primitive : SV_PrimitiveID, inout TriangleStream<Vertex> stream) {
    uint ticket = records.IncrementCounter();
    InterlockedAdd(totals[uint2(primitive, 0)], WaveActiveSum(ticket + 1));
    [unroll] for (uint i = 0; i < 3; ++i) {
        stream.Append(v[i]);
    }
    stream.RestartStrip();
}
