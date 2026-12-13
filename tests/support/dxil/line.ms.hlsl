struct Vertex { float4 p : SV_Position; float4 color : COLOR; };
[outputtopology("line")]
[numthreads(2,1,1)]
void main(uint i : SV_GroupIndex, out vertices Vertex v[2], out indices uint2 t[1]) {
    SetMeshOutputCounts(2, 1);
    v[i].p = float4(i == 0 ? -2.0 : 2.0, 0.875, 0.5, 1);
    v[i].color = float4(0.25, 0.5, 1, 1);
    if (i == 0) t[0] = uint2(0,1);
}
