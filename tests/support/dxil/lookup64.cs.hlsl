StructuredBuffer<uint> source : register(t0);
RWStructuredBuffer<uint> target : register(u0);

static const uint64_t table[] = {
    0x8000000000000000ULL, 0x80000000ffffffffULL, 0x0000000000000000ULL, 0xffffffffffffffffULL,
    0xffffffff00000000ULL, 0x7fffffffffffffffULL, 0x0000000100000003ULL, 0x00000001ffffffffULL,
};
static const uint salt[] = { 13, 29, 43, 67 };

[numthreads(8, 1, 1)]
void main(uint i : SV_GroupIndex) {
    uint64_t a = table[i];
    uint64_t b = table[source[i] & 7];
    uint h = uint(a) ^ (uint(a >> 32) * 31u);
    h = h * 3u + uint(int64_t(a) < int64_t(b));
    h = h * 3u + uint(a >= b);
    target[i] = h ^ salt[i & 3];
}
