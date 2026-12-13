StructuredBuffer<uint> data : register(t0);
RWStructuredBuffer<uint> result : register(u0);
[numthreads(8,1,1)]
void main(uint i : SV_GroupIndex) {
    uint64_t v = (uint64_t(data[i]) << 32) | (0xffffffff - i);
    uint64_t a = WaveReadLaneAt(v, 7 - i) ^ QuadReadAcrossX(v);
    uint64_t b = WaveActiveSum(v) ^ WavePrefixSum(v);
    result[i] = uint(a ^ (b >> 32) ^ b ^ (a >> 32));
}
