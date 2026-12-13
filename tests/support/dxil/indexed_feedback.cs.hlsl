Texture2D<uint> tex[2] : register(t4, space1);
RWStructuredBuffer<uint> output : register(u0);

[numthreads(2,1,1)]
void main(uint i : SV_GroupIndex) {
    uint status;
    uint value = tex[NonUniformResourceIndex(i)].Load(int3(0,0,0), int2(0,0), status);
    output[i] = CheckAccessFullyMapped(status) ? value : 9;
}
