struct Payload { uint parent; uint add; };
struct Vertex { float4 p : SV_Position; float4 color : COLOR; };
groupshared uint colors[3];
[outputtopology("triangle")]
[numthreads(3,1,1)]
void main(uint i : SV_GroupIndex, uint3 tile : SV_GroupID, in payload Payload p,
          out vertices Vertex v[3], out indices uint3 t[1]) {
    colors[i] = p.add + i;
    GroupMemoryBarrierWithGroupSync();
    SetMeshOutputCounts(i == 0 ? 3 : 1, 1);
    v[i].p = float4((i == 1 ? 1.0 : 0.0) + float(tile.x + p.parent) * 0.5 - 1, i == 2 ? 3.0 : -1.0, 0.5, 1);
    v[i].color = float4(float(colors[(i + 1) % 3] - ((i + 1) % 3)) * 0.25, float(tile.x)*0.5, 1, 1);
    if (i == 0) t[0] = uint3(0,1,2);
}
