Texture2D<float4> image : register(t0);
SamplerState s0 : register(s0, space0);
SamplerState s1 : register(s0, space1);
SamplerState s2 : register(s0, space2);
SamplerState s3 : register(s0, space3);
SamplerState s4 : register(s0, space4);
SamplerState s5 : register(s0, space5);
SamplerState s6 : register(s0, space6);
SamplerState s7 : register(s0, space7);
SamplerState s8 : register(s0, space8);
SamplerState s9 : register(s0, space9);
SamplerState s10 : register(s0, space10);
SamplerState s11 : register(s0, space11);
SamplerState s12 : register(s0, space12);
SamplerState s13 : register(s0, space13);
SamplerState s14 : register(s0, space14);
SamplerState s15 : register(s0, space15);
SamplerState s16 : register(s0, space16);
struct Vertex { float4 p : SV_Position; float4 color : COLOR; };
[outputtopology("triangle")]
[numthreads(3,1,1)]
void main(uint i : SV_GroupIndex, uint3 tile : SV_GroupID,
          out vertices Vertex v[3], out indices uint3 t[1]) {
    SetMeshOutputCounts(3, 1);
    v[i].p = float4((i == 1 ? 2.0 : 0.0) + float(tile.x) - 1.0, i == 2 ? 3.0 : -1.0, 0.5, 1);
    v[i].color = image.SampleLevel(s0, float2(0.25, 0.25), 0) +
                 image.SampleLevel(s1, float2(0.25, 0.25), 0) +
                 image.SampleLevel(s2, float2(0.25, 0.25), 0) +
                 image.SampleLevel(s3, float2(0.25, 0.25), 0) +
                 image.SampleLevel(s4, float2(0.25, 0.25), 0) +
                 image.SampleLevel(s5, float2(0.25, 0.25), 0) +
                 image.SampleLevel(s6, float2(0.25, 0.25), 0) +
                 image.SampleLevel(s7, float2(0.25, 0.25), 0) +
                 image.SampleLevel(s8, float2(0.25, 0.25), 0) +
                 image.SampleLevel(s9, float2(0.25, 0.25), 0) +
                 image.SampleLevel(s10, float2(0.25, 0.25), 0) +
                 image.SampleLevel(s11, float2(0.25, 0.25), 0) +
                 image.SampleLevel(s12, float2(0.25, 0.25), 0) +
                 image.SampleLevel(s13, float2(0.25, 0.25), 0) +
                 image.SampleLevel(s14, float2(0.25, 0.25), 0) +
                 image.SampleLevel(s15, float2(0.25, 0.25), 0) +
                 image.SampleLevel(s16, float2(0.25, 0.25), 0);
    if (i == 0) t[0] = uint3(0,1,2);
}
