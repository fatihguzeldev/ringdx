StructuredBuffer<uint> source : register(t0);
RWStructuredBuffer<uint> target : register(u0);

[numthreads(32,2,1)]
void main(uint i : SV_GroupIndex) {
    uint lane = WaveGetLaneIndex();
    uint value = source[i & 7] + i;
    uint sum = WaveActiveSum(value);
    uint prefix = WavePrefixSum(value);
    uint first = WaveReadLaneFirst(value);
    uint other = WaveReadLaneAt(value, 31 - lane);
    uint mask = WaveActiveBallot((value & 1) != 0).x;
    uint mn = WaveActiveMin(value);
    uint active = WaveActiveCountBits(value > 15);
    uint vote = WaveActiveAnyTrue(value < 20) ? 107 : 9;
    if ((lane & 7) == 0)
        target[i >> 3] = (sum + prefix * 3 + other + first * 5 + WaveGetLaneCount() + mn * 11 + active * 7 + vote) ^ mask;
}
