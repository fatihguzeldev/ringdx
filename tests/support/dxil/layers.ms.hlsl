struct Vertex { float4 p : SV_Position; };
struct Primitive { nointerpolation float4 color : COLOR; uint slice : SV_RenderTargetArrayIndex; uint viewport : SV_ViewportArrayIndex; };
[outputtopology("triangle")]
[numthreads(3,1,1)]
void main(uint i : SV_GroupIndex, uint3 tile : SV_GroupID,
          out vertices Vertex v[3], out indices uint3 t[2], out primitives Primitive p[2]) {
    SetMeshOutputCounts(3, 2);
    v[i].p = float4((i == 1 ? 2.0 : 0.0) + float(tile.x) - 1.0, i == 2 ? 3.0 : -1.0, 0.5, 1);
    if (i < 2) {
        t[i] = uint3(0,1,2);
        p[i].color = i == 0 ? float4(0.25, 0.5, 1, 1) : float4(1, 0, 0, 1);
        p[i].slice = i;
        p[i].viewport = 1 - i;
    }
}
