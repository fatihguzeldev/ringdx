struct Vertex { float4 position : SV_Position; float2 uv : TEXCOORD; };
Vertex main(float4 pos : POSITION, float2 uv : TEXCOORD) {
    Vertex v = { pos, uv };
    return v;
}
