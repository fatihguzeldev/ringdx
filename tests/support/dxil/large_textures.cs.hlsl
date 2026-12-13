Texture2D<float4> tex[] : register(t17, space5);
RWByteAddressBuffer result : register(u0);

[numthreads(6,1,1)]
void main(uint i : SV_GroupIndex) {
    uint index = i == 0 ? 0 : i == 1 ? 127 : i == 2 ? 128 :
                 i == 3 ? 999998 : i == 4 ? 999999 : 9;
    float red = tex[NonUniformResourceIndex(index)].Load(int3(0,0,0)).r;
    result.Store(i * 4, asuint(red));
}
