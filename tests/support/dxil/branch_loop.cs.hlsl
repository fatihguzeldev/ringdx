StructuredBuffer<uint> source : register(t0);
RWStructuredBuffer<uint> target : register(u0);

[numthreads(8, 1, 1)]
void main(uint i : SV_GroupIndex) {
    uint a = 7, b = 11;
    [loop] for (uint j = 0; j < i; ++j) {
        uint old = a;
        a = b;
        [branch] if (source[j] & 1)
            b = old + source[i - j] * 3;
        else
            b = old ^ j;
    }
    target[i] = a * 17 + b;
}
