ByteAddressBuffer data : register(t0,space3);
RWByteAddressBuffer counters : register(u0);
cbuffer Params : register(b5, space2) { float intensity; };
struct Vertex { float4 p : SV_Position; float4 color : COLOR; };
[outputtopology("triangle")]
[numthreads(3,1,1)]
void main(uint i : SV_GroupIndex, uint3 tile : SV_GroupID,
          out vertices Vertex v[3], out indices uint3 t[1]) {
    SetMeshOutputCounts(3, 1);
    v[i].p = float4((i == 1 ? 2.0 : 0.0) + float(tile.x) - 1.0, i == 2 ? 3.0 : -1.0, 0.5, 1);
    v[i].color = float4(intensity, asfloat(data.Load(i*4)), 1, 1);
    counters.Store(4*i, tile.x + i);
    if (i == 0) t[0] = uint3(0,1,2);
}
