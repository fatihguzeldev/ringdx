StructuredBuffer<uint> source : register(t0);
RWStructuredBuffer<uint> target : register(u0);

[numthreads(8,1,1)]
void main(uint i : SV_GroupIndex) {
    uint v = 0;
    [loop] for (uint j = 0; j < i; ++j)
        v += WaveActiveSum(source[i - j]);
    target[i] = v;
}
