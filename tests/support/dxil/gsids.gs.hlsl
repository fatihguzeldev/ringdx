struct Vertex { float4 pos : SV_Position; };
[instance(2)]
[maxvertexcount(1)]
void main(point Vertex v[1], uint prim : SV_PrimitiveID, uint inst : SV_GSInstanceID,
          inout PointStream<Vertex> stream) {
    Vertex output = v[0];
    output.pos.xy += float2(prim, inst);
    stream.Append(output);
}
