StructuredBuffer<uint> source : register(t0);
RWStructuredBuffer<uint> target : register(u0);

[numthreads(8, 1, 1)]
void main(uint i : SV_GroupIndex) {
    uint64_t a[8];
    uint x = source[i];
    [loop] for (uint j = 0; j < 8; ++j) {
        a[j] = (uint64_t(x + j) << 32) | uint(0xffffffffu - j);
    }
    a[i] += x;
    uint64_t v = a[(x + 2) & 7];
    target[i] = uint(v) ^ (uint(v >> 32) * 31u);
}
