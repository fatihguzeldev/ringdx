RWByteAddressBuffer result : register(u0);
struct Vertex { float4 position : SV_Position; float4 color : COLOR; };
struct Factors { float edge[3] : SV_TessFactor; float inner : SV_InsideTessFactor; };
[domain("tri")]
Vertex main(Factors f, float3 uvw : SV_DomainLocation, const OutputPatch<Vertex, 3> p, uint patch : SV_PrimitiveID) {
    Vertex v;
    v.position = p[0].position * uvw.x + p[1].position * uvw.y + p[2].position * uvw.z;
    v.color = p[0].color;
    uint factor = WaveActiveMax(uint(f.inner));
    if (uvw.x == 1.0) result.InterlockedAdd(8 + 4 * patch, factor);
    return v;
}
