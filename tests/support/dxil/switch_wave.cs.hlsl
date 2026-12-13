StructuredBuffer<uint> source : register(t0);
RWStructuredBuffer<uint> target : register(u0);

[numthreads(8, 1, 1)]
void main(uint i : SV_GroupIndex) {
    uint x = source[i];
    uint result = 0;
    [branch] switch (x) {
        case 3:
        case 11: result = WaveActiveSum(x); break;
        case 7:
        case 12:
        case 19: result = WaveActiveMax(x) + WavePrefixSum(x); break;
        default: result = WaveActiveSum(i);
    }
    target[i] = result + WaveActiveSum(1u);
}
