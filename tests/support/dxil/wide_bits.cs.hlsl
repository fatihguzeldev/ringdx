StructuredBuffer<uint> source : register(t0);
RWStructuredBuffer<uint> result : register(u0);

[numthreads(8, 1, 1)]
void main(uint i : SV_GroupIndex) {
    uint64_t n = i == 1 ? 0 : uint64_t(source[i] ^ 3) << ((9 * i) & 63);
    int64_t x = i == 6 ? ~int64_t(n) : int64_t(n) - int64_t(i);
    uint64_t r = reversebits(n);
    int64_t a = clamp(x, -6ll, 0x100000000000ll);
    uint64_t b = min(max(r, n), 0x7fffffffffffffffULL);
    uint h = uint(r) + uint(r >> 32) * 11;
    h = h * 31 + countbits(n);
    h = h * 31 + firstbithigh(n);
    h = h * 31 + firstbitlow(n);
    h = h * 31 + firstbithigh(x);
    h = h * 31 + uint(a ^ b);
    result[i] = h * 31 + uint(uint64_t(a ^ b) >> 32);
}
