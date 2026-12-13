StructuredBuffer<uint> source : register(t0);
RWStructuredBuffer<uint> target : register(u0);
[numthreads(8,1,1)]
void main(uint3 id : SV_DispatchThreadID) {
    uint x = source[id.x];
    uint64_t big = uint64_t(x) << 32;
    uint64_t flag = big > 0x800000001ULL;
    uint64_t y = ((x & 1) == 0 ? -1LL : 0LL) ^ flag;
    target[id.x] = uint(y) ^ uint(y >> 32) ^ uint(x < 8) << 16;
}
