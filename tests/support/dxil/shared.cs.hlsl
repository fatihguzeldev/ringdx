StructuredBuffer<uint> source : register(t0);
RWStructuredBuffer<uint> results : register(u0);
groupshared uint cache[64];
groupshared uint sum;
[numthreads(64, 1, 1)]
void main(uint i : SV_GroupIndex) {
    if (!i) sum = 0;
    cache[i] = source[i & 7] + i;
    GroupMemoryBarrierWithGroupSync();
    InterlockedAdd(sum, cache[63-i]);
    GroupMemoryBarrierWithGroupSync();
    if (i < 8) results[i] = sum + cache[(i+1) & 63] + cache[63];
}
