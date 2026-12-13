StructuredBuffer<uint> source : register(t0);
RWStructuredBuffer<uint2> target : register(u0);

[numthreads(4,1,1)]
void main(uint i : SV_GroupIndex) {
    uint64_t x = (uint64_t(source[i]) << 60) | (source[i + 4] * 17);
    int64_t y = int(source[i]) - 9;
    uint64_t z = (uint64_t(source[i + 4]) << 34) + 3;
    uint64_t r = (x / z) ^ (x % z) ^ uint64_t(int64_t(x) / y) ^ uint64_t(int64_t(x) % y);
    target[i] = uint2(uint(r), uint(r >> 32));
}
