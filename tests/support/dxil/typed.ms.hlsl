Buffer<float> data : register(t3,space2);
RWBuffer<uint> results : register(u5,space2);
struct Vertex { float4 p : SV_Position; float4 color : COLOR; };
[outputtopology("triangle")]
[numthreads(3,1,1)]
void main(uint i : SV_GroupIndex, out vertices Vertex v[3], out indices uint3 t[1]) {
    SetMeshOutputCounts(3, 1);
    v[i].p = float4(i == 1 ? 3.0 : -1.0, i == 2 ? 3.0 : -1.0, 0.5, 1);
    v[i].color = float4(data[i], 0, 1, 1);
    results[i] = 17 + i;
    if (i == 0) t[0] = uint3(0,1,2);
}
