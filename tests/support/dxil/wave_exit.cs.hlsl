StructuredBuffer<uint> source : register(t0);
RWStructuredBuffer<uint> target : register(u0);

[numthreads(40,1,1)]
void main(uint i : SV_GroupIndex) {
    uint limit = (i < 32 ? 2 : 1 + (i & 3));
    uint last = 0;
    [loop] for (uint j = 0; j < limit; ++j)
        last = WaveActiveSum(source[i & 7] + j);
    uint after = WaveActiveSum(last);
    if (i >= 32)
        target[i - 32] = last + (after << 12);
}
