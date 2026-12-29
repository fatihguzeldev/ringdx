StructuredBuffer<uint> source : register(t0);
RWStructuredBuffer<uint> target : register(u0);
static const min16int offsets[4] = { -1, 3, -8, 11 };
static const min16float factors[4] = { 0.25, -1.5, 2.0, 4.5 };
[numthreads(8, 1, 1)]
void main(uint i : SV_GroupIndex) {
    min16int a[4];
    [unroll] for (uint j = 0; j != 4; ++j) a[j] = min16int(int(source[j + i % 4]) + offsets[j]);
    uint r = source[i] % 4;
    target[i] = asuint(float(a[r] * factors[r])) ^ uint(offsets[r]);
}
