StructuredBuffer<uint> source : register(t0);
RWStructuredBuffer<uint> target : register(u0);

[numthreads(8, 1, 1)]
void main(uint i : SV_GroupIndex) {
    uint sum = 0;
    [loop] for (uint j = 0; j < i; ++j) {
        [branch] if ((i + j) & 1)
            sum += WaveActiveSum(source[i - j]);
        else
            sum += WaveActiveCountBits(source[i] > 7);
    }
    target[i] = sum;
}
