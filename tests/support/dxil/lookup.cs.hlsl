StructuredBuffer<uint> source : register(t0);
RWStructuredBuffer<uint> target : register(u0);
static const uint a[] = { 29u, 3u, 17u, 13u, 4294967293u, 7u, 31u, 43u };
static const float b[] = { 0.5f, 1.25f, 2.75f, 4.0f };

[numthreads(8,1,1)]
void main(uint i : SV_GroupIndex) {
    uint x = source[i];
    target[i] = a[(x + i) & 7] ^ uint(b[i & 3] * 4.0f);
}
