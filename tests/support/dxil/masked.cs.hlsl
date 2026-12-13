StructuredBuffer<uint> source : register(t0);
RWStructuredBuffer<uint> target : register(u0);

[numthreads(8,1,1)]
void main(uint i : SV_GroupIndex) {
    uint x = source[i];
    [branch] if (x < 9) {
        uint v = source[7 - i];
        uint first = WaveReadLaneFirst(v);
        uint sum = WaveActiveSum(v);
        uint prefix = WavePrefixSum(v);
        uint mask = WaveActiveBallot(true).x;
        target[i] = sum + prefix * 128 + first * 16384 + mask * 1048576;
    } else {
        uint from = WaveReadLaneAt(x, 3);
        uint product = WaveActiveProduct(x);
        uint flags = WaveIsFirstLane() | (WaveActiveAllTrue(x > 8) << 1);
        target[i] = product + from * 65536 + flags * 16777216;
    }
}
