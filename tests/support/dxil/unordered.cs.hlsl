ByteAddressBuffer source : register(t0);
RWByteAddressBuffer result : register(u0);
[numthreads(8, 1, 1)]
void main(uint lane : SV_GroupIndex) {
    float a = asfloat(source.Load(4 * lane));
    float b = asfloat(source.Load(4 * (7 - lane)));
    result.Store(4 * lane, uint(!(a > b)) | (uint(!(a <= b)) << 1) |
        (uint(a != b) << 2) | (uint(isnan(a) || isnan(b)) << 3));
}
