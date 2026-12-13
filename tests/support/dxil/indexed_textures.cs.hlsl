cbuffer Params : register(b3) { uint selector; }
Texture2D<float4> tex[2] : register(t17, space7);
SamplerState state[2] : register(s0, space13);
RWStructuredBuffer<uint> outputs[2] : register(u13, space9);

[numthreads(2,1,1)]
void main(uint i : SV_GroupIndex) {
    float4 value = tex[selector].SampleLevel(state[NonUniformResourceIndex(i)], float2(1.25f, .5f), 0.f);
    outputs[NonUniformResourceIndex(i)][0] = asuint(value.r);
}
