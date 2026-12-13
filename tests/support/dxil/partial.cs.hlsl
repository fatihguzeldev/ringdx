StructuredBuffer<uint> source : register(t0);
RWStructuredBuffer<uint> target : register(u0);

[numthreads(40,1,1)]
void main(uint i : SV_GroupIndex) {
    uint value = source[i & 7] + i;
    uint prefix = WavePrefixCountBits(value >= 45);
    uint mask = WaveActiveBitXor(value);
    uint sum = WaveActiveSum(value);
    uint active = WaveActiveCountBits(true);
    uint all = WaveActiveAllTrue(value > 30);
    uint eq = WaveActiveAllEqual(value >> 5);
    uint first = WaveIsFirstLane();
    if (i >= 32) {
        target[i - 32] = prefix + mask * 16 + sum * 1024 + active * 65536 + (all + eq * 2 + first * 4) * 16777216;
    }
}
