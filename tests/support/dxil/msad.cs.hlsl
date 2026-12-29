StructuredBuffer<uint> source : register(t0);
RWStructuredBuffer<uint> target : register(u0);

[numthreads(8, 1, 1)]
void main(uint i : SV_GroupIndex) {
    uint x = source[i], y = source[7 - i];
    uint4 s = msad4(x * 0x400490u, uint2(y * 0x8159003u, x * 0x61207fbu), uint4(i, 2, 3, 4));
    target[i] = s.x + s.y * 7 + s.z * 17 + s.w * 31;
}
