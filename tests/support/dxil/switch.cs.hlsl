StructuredBuffer<uint> source : register(t0);
RWStructuredBuffer<uint> target : register(u0);

[numthreads(8, 1, 1)]
void main(uint i : SV_GroupIndex) {
    uint x = source[i];
    uint result;
    [branch] switch (x) {
        case 3: result = x * 2 + i; break;
        case 8:
        case 12: result = 3 * x - i; break;
        case 11: result = source[7 - i]; break;
        case 19: result = x ^ i; break;
        default: result = 100 + x;
    }
    target[i] = result;
}
