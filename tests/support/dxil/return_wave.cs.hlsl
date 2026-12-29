StructuredBuffer<uint> source : register(t0);
RWStructuredBuffer<uint> target : register(u0);
[numthreads(8, 1, 1)]
void main(uint i : SV_GroupIndex) {
    uint x = source[i];
    target[i] = x;
    if (x < 5) return;
    uint sum = 0;
    [loop] for (uint j = 0; j < 4; ++j) {
        if (x == 7 + j) {
            target[i] = sum + j;
            return;
        }
        if ((x + j) % 3 == 2) continue;
        sum += WaveActiveSum(x);
    }
    target[i] = sum + WaveActiveCountBits(true);
}
