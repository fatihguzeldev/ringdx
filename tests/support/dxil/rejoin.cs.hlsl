StructuredBuffer<uint> source : register(t0);
RWStructuredBuffer<uint> target : register(u0);

[numthreads(8,1,1)]
void main(uint i : SV_GroupIndex) {
    uint x = source[i];
    [branch] if (x >= 9)
        x += source[7 - i];
    else
        x = x * 3 + 2;
    target[i] = WaveActiveSum(x) ^ WavePrefixSum(x);
}
