StructuredBuffer<uint> source : register(t0);
RWStructuredBuffer<uint> target : register(u0);

[numthreads(40,1,1)]
void main(uint i : SV_GroupIndex) {
    uint v = source[i & 7];
    uint y = v;
    [branch] if (i >= 32) {
        [branch] if (v > 8) {
            uint x = source[39 - i];
            y = WaveActiveMin(x) + WaveActiveMax(x) * 32;
            [branch] if (x < 10)
                y += WaveReadLaneFirst(x) * 1024 + WaveActiveCountBits(true) * 65536;
        } else {
            y += WavePrefixProduct(v);
        }
    }
    uint count = WaveActiveCountBits(y != v);
    if (i >= 32) target[i - 32] = y + count * 16777216;
}
