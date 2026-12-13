Texture2D<float4> tex[] : register(t17, space5);
SamplerState samplers[] : register(s3, space6);
RWByteAddressBuffer result : register(u0);

[numthreads(8,1,1)]
void main(uint i : SV_GroupIndex) {
    uint t = i == 0 ? 0 : i == 1 ? 127 : i == 2 ? 128 :
             i == 3 ? 999998 : i == 4 ? 999999 : 9;
    uint s = i == 0 ? 0 : i == 1 ? 15 : i == 2 ? 16 :
             i == 3 ? 2047 : i == 4 ? 2046 : i == 5 ? 0 : i == 6 ? 2047 : 16;
    float red = tex[NonUniformResourceIndex(t)].SampleLevel(
        samplers[NonUniformResourceIndex(s)], float2(1.25, 0.5), 0).r;
    result.Store(i * 4, asuint(red));
}
