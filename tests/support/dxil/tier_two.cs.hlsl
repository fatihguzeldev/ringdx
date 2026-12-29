struct Constant { uint value; };
ConstantBuffer<Constant> data[14] : register(b0);
Texture2D<float4> textures[] : register(t17, space5);
SamplerState samplers[] : register(s3, space6);
RWStructuredBuffer<uint> result[64] : register(u0);

[numthreads(64, 1, 1)]
void main(uint i : SV_GroupIndex) {
    uint t = NonUniformResourceIndex(i * 15871);
    uint s = NonUniformResourceIndex(i * 32 + 31);
    float texel = textures[t].Load(int3(0, 0, 0)).r;
    float border = textures[t].SampleLevel(samplers[s], float2(1.25, 0.5), 0).r;
    uint bias = data[NonUniformResourceIndex(i % 14)].value;
    result[NonUniformResourceIndex(i)][0] = asuint(texel + border) + bias;
}
