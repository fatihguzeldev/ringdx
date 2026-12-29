struct Vertex { float4 position : SV_Position; float4 color : COLOR; };
struct Payload { uint parent; uint add; };

ByteAddressBuffer palette : register(t5, space2);
[outputtopology("triangle")]
[numthreads(3,1,1)]
[shader("mesh")]
void build(uint i : SV_GroupIndex, uint3 tile : SV_GroupID, in payload Payload p,
          out vertices Vertex v[3], out indices uint3 t[1]) {
    SetMeshOutputCounts(3, 1);
    v[i].position = float4((i == 1 ? 1.0 : 0.0) + float(tile.x + p.parent) * 0.5 - 1, i == 2 ? 3.0 : -1.0, 0.5, 1);
    v[i].color = float4(float(p.add + palette.Load(0)) * 0.25, float(tile.x)*0.5, 1, 1);
    if (i == 0) t[0] = uint3(0,1,2);
}

groupshared Payload p;
[numthreads(1,1,1)]
[shader("amplification")]
void launch(uint3 id: SV_GroupID) {
    p.parent = id.x;
    p.add = 2 + id.x;
    DispatchMesh(id.x + 1, 1, 1, p);
}

[shader("pixel")]
float4 color(Vertex v) : SV_Target { return v.color; }

struct Pos { float4 p : SV_Position; };
struct Primitive { nointerpolation float4 color : COLOR; bool culled : SV_CullPrimitive; };
[outputtopology("triangle")]
[numthreads(3,1,1)]
[shader("mesh")]
void simple(uint i : SV_GroupIndex, uint3 tile : SV_GroupID,
          out vertices Pos v[3], out indices uint3 t[2], out primitives Primitive p[2]) {
    SetMeshOutputCounts(3, 2);
    v[i].p = float4((i == 1 ? 2.0 : 0.0) + float(tile.x) - 1.0, i == 2 ? 3.0 : -1.0, 0.5, 1);
    if (i < 2) {
        t[i] = uint3(0,1,2);
        p[i].color = i == 0 ? float4(0.25, 0.5, 1, 1) : float4(1, 0, 0, 1);
        p[i].culled = i == 1;
    }
}

[outputtopology("triangle")]
[numthreads(3,1,1)]
[shader("mesh")]
void alternate(uint i : SV_GroupIndex, uint3 tile : SV_GroupID,
          out vertices Pos v[3], out indices uint3 t[2], out primitives Primitive p[2]) {
    SetMeshOutputCounts(3, 2);
    v[i].p = float4((i == 1 ? 2.0 : 0.0) + float(tile.x) - 1.0, i == 2 ? 3.0 : -1.0, 0.5, 1);
    if (i < 2) {
        t[i] = uint3(0,1,2);
        p[i].color = i == 0 ? float4(1, 0.5, 0.25, 1) : float4(1, 0, 0, 1);
        p[i].culled = i == 1;
    }
}
