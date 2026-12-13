StructuredBuffer<uint> source : register(t0);
RWStructuredBuffer<uint> target : register(u0);

[numthreads(8,1,1)]
void main(uint lane : SV_GroupIndex) {
    uint sum = 0;
    [loop] for (uint i = 0; i < 3; ++i) {
        uint x = source[(lane + i) & 7];
        if (x == 9) break;
        [loop] for (uint j = 0; j < (x & 3); ++j) {
            uint v = source[(lane + j) & 7];
            if (v == 11) break;
            sum += WaveActiveSum(v);
        }
        sum += WaveActiveSum(x);
    }
    target[lane] = sum;
}
