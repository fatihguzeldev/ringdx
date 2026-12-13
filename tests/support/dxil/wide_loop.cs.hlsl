StructuredBuffer<uint> source : register(t0);
RWStructuredBuffer<uint2> target : register(u0);

[numthreads(4,1,1)]
void main(uint i : SV_GroupIndex) {
    uint64_t a = 0x8000000000000000ULL, b = 0x1ffffffffULL;
    [loop] for (uint j = 0; j < i; ++j) {
        uint64_t next = a + b * source[j];
        a = b;
        b = next;
    }
    uint64_t r = a ^ b;
    target[i] = uint2(uint(r), uint(r >> 32));
}
