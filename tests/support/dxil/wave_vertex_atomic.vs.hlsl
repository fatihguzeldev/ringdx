RWByteAddressBuffer result : register(u0);
struct Vertex { float4 position : SV_Position; float4 color : COLOR; };
Vertex main(float4 pos : POSITION, float4 color : COLOR, uint vertex : SV_VertexID) {
    uint previous;
    result.InterlockedAdd(4 * vertex, WaveActiveSum(vertex + 1), previous);
    result.Store(12 + 4 * vertex, WaveActiveSum(previous + 1));
    Vertex v = { pos, color };
    return v;
}
