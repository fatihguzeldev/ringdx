StructuredBuffer<uint> source : register(t0);
RWStructuredBuffer<uint2> target : register(u0);

[numthreads(4,1,1)]
void main(uint i : SV_GroupIndex) {
    uint64_t x = (uint64_t(source[i]) << 32) | (0xffffffffu - source[i+4]);
    int64_t offset = int(source[i]) - 10;
    uint64_t y = (x + offset) * 0x12345678abcdef01ULL;
    uint shift = (source[i] * 7 + 8 + i * 32) & 63;
    uint64_t z = (y >> shift) ^ (x << shift) ^ uint64_t(int64_t(y) >> shift);
    uint64_t r = int64_t(y) < offset ? z - x : z + x;
    target[i] = uint2(uint(r), uint(r >> 32));
}
