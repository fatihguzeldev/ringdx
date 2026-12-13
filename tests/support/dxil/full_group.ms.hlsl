struct Vertex { float4 p : SV_Position; };
struct Primitive { nointerpolation float4 color : COLOR; bool culled : SV_CullPrimitive; };
[outputtopology("triangle")]
[numthreads(128,1,1)]
void main(uint i : SV_GroupIndex, uint3 tile : SV_GroupID,
          out vertices Vertex v[256], out indices uint3 t[256], out primitives Primitive p[256]) {
    SetMeshOutputCounts(256, 256);
    v[i].p = float4(0, 0, 0, 1);
    v[i+128].p = float4((i == 126 ? 2.0 : 0.0) + float(tile.x) - 1.0, i == 127 ? 3.0 : -1.0, 0.5, 1);
    t[i] = uint3(0,1,2);
    p[i].color = float4(1, 0, 0, 1);
    p[i].culled = true;
    t[i+128] = uint3(253,254,255);
    p[i+128].color = float4(0.25, 0.5, 1, 1);
    p[i+128].culled = i != 127;
}
