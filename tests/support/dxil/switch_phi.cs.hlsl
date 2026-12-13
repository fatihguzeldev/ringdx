StructuredBuffer<uint> source : register(t0);
RWStructuredBuffer<uint> target : register(u0);

[numthreads(8, 1, 1)]
void main(uint i : SV_GroupIndex) {
    uint x = source[i];
    uint result;
    [branch] switch (x) {
        case 3:
        case 8: result = 42; break;
        case 7:
        case 12: result = x + i; break;
        case 19: result = source[7-i]; break;
        default: result = 9;
    }
    target[i] = result;
}
