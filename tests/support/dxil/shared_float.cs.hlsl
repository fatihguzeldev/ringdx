StructuredBuffer<uint> source : register(t0);
RWStructuredBuffer<uint> results : register(u0);
groupshared float scratch[8192];
[numthreads(8, 1, 1)]
void main(uint i : SV_GroupIndex) {
    scratch[8191 - i] = float(source[i]) * 0.5;
    GroupMemoryBarrierWithGroupSync();
    results[i] = uint(scratch[8184 + i] * 4);
}
