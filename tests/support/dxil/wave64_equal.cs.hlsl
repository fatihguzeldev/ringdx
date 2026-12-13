StructuredBuffer<uint> data : register(t0);
RWStructuredBuffer<uint> result : register(u0);
[numthreads(8,1,1)]
void main(uint i : SV_GroupIndex) {
    uint64_t v = (uint64_t(data[i]) << 32) | 0x12345678;
    result[i] = (WaveActiveAllEqual(v) ? 1u : 0u)
        | (WaveActiveAllEqual(WaveReadLaneFirst(v)) ? 2u : 0u);
}
