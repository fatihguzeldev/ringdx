StructuredBuffer<uint> source : register(t0);
RWStructuredBuffer<uint> target : register(u0);

[numthreads(8,1,1)]
void main(uint3 id : SV_DispatchThreadID) {
    uint i = id.x;
    uint x = source[i];
    [branch] if (x >= 9) {
        x += source[7 - i];
    } else {
        x = x * 3 + 2;
    }
    target[i] = x ^ (i < 4 ? 11 : 19);
}
