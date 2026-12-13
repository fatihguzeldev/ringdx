Texture2DArray<float4> image : register(t3, space2);
SamplerState bilinear : register(s0);
struct Vertex { float4 p : SV_Position; float4 color : COLOR; };
[outputtopology("triangle")]
[numthreads(3,1,1)]
void main(uint i : SV_GroupIndex, out vertices Vertex v[3], out indices uint3 t[1]) {
    SetMeshOutputCounts(3, 1);
    v[i].p = float4(i == 1 ? 3.0 : -1.0, i == 2 ? 3.0 : -1.0, 0.5, 1);
    uint w,h,layers,levels;
    image.GetDimensions(0, w, h, layers, levels);
    float4 a = image.SampleLevel(bilinear, float3(0.25,0.25,layers - 1), 0);
    float4 b = image.Load(int4(4 + i,0,0,0));
    float4 c = image.Load(int4(i,0,layers - 1,0));
    v[i].color = float4(a.r, b.g, c.r, 1);
    if (i == 0) t[0] = uint3(0,1,2);
}
