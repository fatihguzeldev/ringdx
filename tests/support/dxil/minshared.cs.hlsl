StructuredBuffer<uint> source : register(t0);
RWStructuredBuffer<uint> target : register(u0);
groupshared min16int data[8];
[numthreads(8, 1, 1)]
void main(uint i : SV_GroupIndex) {
    data[i] = min16int(int(source[i]) - 11);
    GroupMemoryBarrierWithGroupSync();
    target[i] = uint(data[7 - i]);
}
