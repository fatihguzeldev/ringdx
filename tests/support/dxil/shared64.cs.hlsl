StructuredBuffer<uint> source : register(t0);
RWStructuredBuffer<uint> target : register(u0);
groupshared uint64_t cells[8];
groupshared int64_t bias;
[numthreads(8, 1, 1)]
void main(uint i : SV_GroupIndex) {
    uint x = source[i];
    cells[i] = (uint64_t(x) << 32) | (0xffffffffu - i);
    if (i == 0) bias = -int64_t(x);
    GroupMemoryBarrierWithGroupSync();
    uint64_t v = cells[7 - i] + cells[5] + uint64_t(bias);
    target[i] = uint(v) ^ (uint(v >> 32) * 31);
}
