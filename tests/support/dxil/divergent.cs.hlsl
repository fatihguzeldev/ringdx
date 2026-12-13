StructuredBuffer<uint> source : register(t0);
RWStructuredBuffer<uint> target : register(u0);

[numthreads(32,1,1)]
void main(uint i : SV_GroupIndex) {
    if (i & 1)
        target[i] = WaveActiveSum(source[i]);
}
