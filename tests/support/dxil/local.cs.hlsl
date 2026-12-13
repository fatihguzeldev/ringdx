StructuredBuffer<uint> source : register(t0);
RWStructuredBuffer<uint> target : register(u0);

[numthreads(8, 1, 1)]
void main(uint i : SV_GroupIndex) {
    uint a[8];
    float b[8];
    uint x = source[i];
    [unroll] for (uint j = 0; j < 8; ++j) {
        a[j] = x + j * 7;
        b[j] = float(x * j) * 0.5f;
    }
    a[i] += 31;
    b[(x + i) & 7] += 5.0f;
    target[i] = a[(x + 2) & 7] + uint(b[(i + 1) & 7] * 2.0f);
}
