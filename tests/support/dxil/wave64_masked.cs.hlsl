StructuredBuffer<uint> data : register(t0);
RWStructuredBuffer<uint> result : register(u0);
[numthreads(8,1,1)]
void main(uint i : SV_GroupIndex) {
    uint x = data[i];
    int64_t v = (int64_t(int(x) - 10) << 32) | (0xffffffff - i);
    int64_t a;
    if (x < 10) {
        a = WaveActiveMax(v) ^ WaveActiveMin(v) ^ WaveActiveProduct(v);
    } else {
        a = WaveReadLaneFirst(v) ^ WaveActiveSum(v) ^ WavePrefixProduct(v);
    }
    result[i] = uint(a) * 31 + uint(a >> 32);
}
