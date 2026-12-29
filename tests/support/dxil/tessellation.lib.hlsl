struct Vertex { float4 position : SV_Position; float4 color : COLOR; };
struct Factors { float edge[3] : SV_TessFactor; float inner : SV_InsideTessFactor; };
[shader("vertex")]
Vertex passthrough(float4 pos : POSITION) { Vertex v = { pos, float4(1,0,0,1) }; return v; }
Factors patchConstants(InputPatch<Vertex, 3> vertices) {
    Factors f = { {2, 2, 2}, 2 };
    return f;
}
[domain("tri")]
[partitioning("integer")]
[outputtopology("triangle_cw")]
[outputcontrolpoints(3)]
[patchconstantfunc("patchConstants")]
[shader("hull")]
Vertex controls(InputPatch<Vertex, 3> vertices, uint i : SV_OutputControlPointID) {
    Vertex v = vertices[i];
    v.color.b *= 0.5f;
    return v;
}

[shader("domain")]
[domain("tri")]
Vertex evaluate(Factors f, float3 uvw : SV_DomainLocation, const OutputPatch<Vertex, 3> p) {
    Vertex v;
    v.position = p[0].position * uvw.x + p[1].position * uvw.y + p[2].position * uvw.z;
    v.color = p[0].color;
    v.color.r /= f.inner;
    return v;
}

[shader("pixel")]
float4 color(Vertex v) : SV_Target { return v.color; }
