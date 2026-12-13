StructuredBuffer<uint64_t> source : register(t0);
RWStructuredBuffer<uint64_t> result : register(u0);
cbuffer Params : register(b0) { uint64_t2 factors[4]; };

[numthreads(4, 1, 1)]
void main(uint i : SV_GroupIndex) {
    uint64_t n = source[i];
    uint64_t2 ab = factors[uint(n) & 3];
    uint64_t r = mad(n, ab.x, ab.y);
    result[i] = uint64_t(mad(int64_t(r), int64_t(ab.y), -int64_t(n)));
}
