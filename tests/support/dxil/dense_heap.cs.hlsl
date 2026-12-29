Texture2D<float4> textures[] : register(t17, space5);
SamplerState samplers[] : register(s3, space6);
RWByteAddressBuffer result : register(u0);

[numthreads(64, 1, 1)]
void main(uint i : SV_DispatchThreadID) {
    uint t = NonUniformResourceIndex(i);
    uint s = NonUniformResourceIndex(i & 2047);
    float texel = textures[t].Load(int3(0, 0, 0)).r;
    float border = textures[t].SampleLevel(samplers[s], float2(1.25, 0.5), 0).r;
    result.Store(i * 4, asuint(texel + border));
}
