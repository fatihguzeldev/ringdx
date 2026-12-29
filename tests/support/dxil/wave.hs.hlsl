struct Vertex { float4 position : SV_Position; float4 color : COLOR; };
struct Factors { float edge[3] : SV_TessFactor; float inner : SV_InsideTessFactor; };
Factors patchConstants(InputPatch<Vertex, 3> vertices) {
    Factors f = { {2, 2, 2}, 2 };
    return f;
}
[domain("tri")]
[partitioning("integer")]
[outputtopology("triangle_cw")]
[outputcontrolpoints(3)]
[patchconstantfunc("patchConstants")]
Vertex main(InputPatch<Vertex, 3> vertices, uint i : SV_OutputControlPointID) {
    Vertex v = vertices[i];
    v.color.b = WaveActiveSum(v.color.b) * 0.25f;
    return v;
}
