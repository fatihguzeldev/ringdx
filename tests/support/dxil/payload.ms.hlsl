struct Payload { uint parent; uint add; };
struct Vertex { float4 p : SV_Position; float4 color : COLOR; };
[outputtopology("triangle")]
[numthreads(3,1,1)]
void main(uint i : SV_GroupIndex, uint3 tile : SV_GroupID, in payload Payload p,
          out vertices Vertex v[3], out indices uint3 t[1]) {
    SetMeshOutputCounts(3, 1);
    v[i].p = float4((i == 1 ? 1.0 : 0.0) + float(tile.x + p.parent) * 0.5 - 1, i == 2 ? 3.0 : -1.0, 0.5, 1);
    v[i].color = float4(float(p.add) * 0.25, float(tile.x)*0.5, 1, 1);
    if (i == 0) t[0] = uint3(0,1,2);
}
