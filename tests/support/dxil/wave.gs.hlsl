struct Vertex { float4 position : SV_Position; float4 color : COLOR; };
[maxvertexcount(3)]
void main(triangle Vertex v[3], inout TriangleStream<Vertex> stream) {
    [unroll] for (uint i = 0; i < 3; ++i) {
        Vertex outVertex = v[i];
        outVertex.color.b = WaveActiveSum(v[i].color.b) * 0.125;
        stream.Append(outVertex);
    }
    stream.RestartStrip();
}
