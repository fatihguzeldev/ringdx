ByteAddressBuffer source : register(t0);
RWByteAddressBuffer target : register(u0);

[numthreads(4,1,1)]
void main(uint i : SV_GroupIndex) {
    uint2 v = source.Load2(i * 8);
    target.Store2(i * 8, uint2(v.x ^ v.y, v.y * 3));
}
