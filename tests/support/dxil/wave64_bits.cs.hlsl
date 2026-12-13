StructuredBuffer<uint> data : register(t0);
RWStructuredBuffer<uint> result : register(u0);
[numthreads(8,1,1)]
void main(uint i : SV_GroupIndex) {
    uint64_t v = (uint64_t(data[i]) << 32) | (0xffffffff - i);
    uint64_t a = WaveActiveBitXor(v) ^ WaveActiveBitAnd(v) ^ WaveActiveBitOr(v);
    result[i] = uint(a) + 31 * uint(a >> 32);
}
