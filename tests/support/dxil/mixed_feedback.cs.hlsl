StructuredBuffer<uint> source[1000000] : register(t0, space3);
Texture2D<uint> tiles : register(t4, space1);
RWStructuredBuffer<uint> output : register(u0);
[numthreads(8,1,1)]
void main(uint i : SV_GroupIndex) {
    uint status;
    uint x = tiles.Load(int3(0,0,0), int2(0,0), status);
    output[i] = (CheckAccessFullyMapped(status) ? x : 1) + source[NonUniformResourceIndex(i)][0];
}
