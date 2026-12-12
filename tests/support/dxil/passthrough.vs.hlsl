struct Vertex { float4 position : SV_Position; float4 color : COLOR; };
Vertex main(float4 pos : POSITION, float4 color : COLOR) {
    Vertex v = { pos, color };
    return v;
}
