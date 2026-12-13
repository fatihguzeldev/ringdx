// (2^32 - 1)^k modulo 2^64, retaining the low-product carry.
uint64_t power(uint k) {
    uint64_t term = uint64_t(k) << 32;
    return (k & 1) ? term - 1 : 1 - term;
}
float4 main(float4 p : SV_Position) : SV_Target {
    uint lane = WaveGetLaneIndex();
    uint n = WaveActiveCountBits(true);
    uint before = WavePrefixCountBits(true);
    uint64_t unit = (uint64_t(7) << 32) | 0xffffffff;
    uint64_t v = (uint64_t(lane) << 32) | (0xffffffff - lane);
    uint64_t sum = WaveActiveSum(unit);
    uint64_t prefix = WavePrefixSum(unit);
    uint64_t factor = 0xffffffffu;
    uint64_t product = WaveActiveProduct(factor);
    uint64_t partial = WavePrefixProduct(factor);
    uint rank = WavePrefixCountBits((lane & 1) != 0);
    uint count = WaveActiveCountBits((lane & 1) != 0);
    bool masked = true;
    if (lane & 1) {
        uint64_t group = WaveActiveProduct(factor);
        uint64_t prior = WavePrefixProduct(factor);
        masked = group == power(count) && prior == power(rank);
    }
    uint64_t first = WaveReadLaneFirst(v);
    bool order = WaveActiveMin(v) == first && WaveActiveMax(v) >= v;
    bool equal = WaveActiveAllEqual(first) && WaveReadLaneAt(v, lane) == v;
    bool parity = WaveActiveBitXor(unit) == ((n & 1) ? unit : 0);
    return float4(sum == unit * n && prefix == unit * before, order && equal && masked,
        product == power(n), partial == power(before) && parity);
}
