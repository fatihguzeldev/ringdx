ByteAddressBuffer source : register(t0);
RWByteAddressBuffer result : register(u0);
[numthreads(8, 1, 1)]
void main(uint id : SV_DispatchThreadID) {
    uint x = source.Load(id * 4);
    // Both signs of zero, infinity, subnormals and NaNs.
    uint bits = (id << 31) | ((id & 2) ? 0x7f800000 : 0) | ((id & 4) ? x : 0);
    float f = asfloat(bits);
    uint code = (uint)isnan(f) | ((uint)isinf(f) << 1) | ((uint)isfinite(f) << 2);
    float value = float(x) - 10.0;
    uint h = f32tof16(value);
    result.Store(id * 4, h | (code << 16) | (uint)(f16tof32(h) == value) << 24);
}
