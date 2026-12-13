StructuredBuffer<uint> source : register(t0);
RWStructuredBuffer<uint> results : register(u0);
groupshared uint cells[8];
[numthreads(8, 1, 1)]
void main(uint i : SV_GroupIndex) {
    cells[i] = source[i];
    GroupMemoryBarrierWithGroupSync();
    uint old;
    InterlockedCompareExchange(cells[7-i], 11, 77, old);
    GroupMemoryBarrierWithGroupSync();
    results[i] = cells[i] + WaveActiveSum(old);
}
