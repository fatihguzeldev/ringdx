Texture2D<float4> image : register(t3, space2);
RWTexture2D<float4> target : register(u5, space2);
SamplerState bilinear : register(s0);
struct Vertex { float4 p : SV_Position; float4 color : COLOR; };
[outputtopology("triangle")]
[numthreads(3,1,1)]
void main(uint i : SV_GroupIndex, uint3 tile : SV_GroupID,
          out vertices Vertex v[3], out indices uint3 t[1]) {
    SetMeshOutputCounts(3, 1);
    v[i].p = float4((i == 1 ? 2.0 : 0.0) + float(tile.x) - 1.0, i == 2 ? 3.0 : -1.0, 0.5, 1);
    float4 c = image.SampleLevel(bilinear, float2(0.25,0.25), 0);
    v[i].color = c;
    target[uint2(i,tile.x)] = c.gbra;
    if (i == 0) t[0] = uint3(0,1,2);
}
