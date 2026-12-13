ByteAddressBuffer source : register(t0);
RWByteAddressBuffer result : register(u0);
[numthreads(8, 1, 1)]
void main(uint id : SV_DispatchThreadID) {
    uint x = source.Load(id * 4);
    // Lanes 1 and 2 straddle a rounding tie separated by just a few low bits.
    uint high = id == 0 ? 0 : (id < 3 ? 0x01000001 : (id == 3 ? 0x80000001 : x));
    uint low = id == 1 ? 0 : x * 257;
    uint64_t a = (uint64_t(high) << 32) | low;
    int64_t b = int64_t(int(x) - 10) * 0x0000000100000101ll;
    float f = float(a);
    float g = float(b);
    uint64_t u = uint64_t(f);
    int64_t s = int64_t(g);
    uint hash = asuint(f) * 31 + asuint(g);
    hash = (hash * 31 + uint(u)) * 31 + uint(u >> 32);
    hash = (hash * 31 + uint(s)) * 31 + uint(s >> 32);
    result.Store(id * 4, hash);
}
