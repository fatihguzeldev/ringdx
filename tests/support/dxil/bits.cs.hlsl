StructuredBuffer<uint> source : register(t0);
RWStructuredBuffer<uint> target : register(u0);

[numthreads(8,1,1)]
void main(uint3 id : SV_DispatchThreadID) {
    uint x = source[id.x];
    uint y = max(x, 6u);
    uint z = min(y, 13u);
    target[id.x] = reversebits(z) ^ (firstbithigh(x) << 12) ^
        (firstbitlow(x) << 8) ^ (countbits(x) << 4) ^ ((x * 23u) % y);
}
