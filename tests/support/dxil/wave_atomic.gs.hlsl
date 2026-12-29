RWByteAddressBuffer result : register(u0);
struct Vertex { float4 position : SV_Position; float4 color : COLOR; };
[maxvertexcount(3)]
void main(triangle Vertex v[3], uint primitive : SV_PrimitiveID, inout TriangleStream<Vertex> stream) {
    uint previous;
    result.InterlockedAdd(4 * primitive, WaveActiveSum(primitive + 1), previous);
    result.Store(8 + 4 * primitive, WaveActiveSum(previous + 1));
    [unroll] for (uint i = 0; i < 3; ++i) {
        stream.Append(v[i]);
    }
    stream.RestartStrip();
}
