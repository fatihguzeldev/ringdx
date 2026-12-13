StructuredBuffer<uint> source : register(t0);
RWStructuredBuffer<uint> target : register(u0);

[numthreads(8,1,1)]
void main(uint i : SV_GroupIndex) {
    uint n = source[i] & 7;
    uint sum = 0;
    [loop] for (uint j = 0; j < n; ++j) {
        uint x = source[(j + i) & 7];
        [branch] if (x == 11) { sum += 200; break; }
        sum += WaveActiveSum(x);
        [branch] if (x == 9) break;
        sum += 4;
    }
    target[i] = sum + WaveActiveCountBits(n != 0);
}
