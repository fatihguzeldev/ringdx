struct Vertex { float4 p : SV_Position; float4 color : COLOR; };
struct Primitive { bool culled : SV_CullPrimitive; };
[outputtopology("triangle")]
[numthreads(3,1,1)]
void main(uint i : SV_GroupIndex, uint3 tile : SV_GroupID,
          out vertices Vertex v[3], out indices uint3 t[2], out primitives Primitive p[2]) {
    SetMeshOutputCounts(3, 2);
    v[i].p = float4((i == 1 ? 2.0 : 0.0) + float(tile.x) - 1.0, i == 2 ? 3.0 : -1.0, 0.5, 1);
    v[i].color = float4(0.25,0.5,1,1);
    if (i < 2) {
        t[i] = i == 0 ? uint3(0,0,0) : uint3(0,1,2);
        p[i].culled = i == 0;
    }
}
