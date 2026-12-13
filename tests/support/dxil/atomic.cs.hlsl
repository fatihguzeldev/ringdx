StructuredBuffer<uint> source : register(t0);
RWStructuredBuffer<uint> target : register(u0);

[numthreads(8,1,1)]
void main(uint index : SV_GroupIndex) {
    uint first, previous;
    InterlockedExchange(target[index], source[index], first);
    DeviceMemoryBarrierWithGroupSync();
    uint next = (index + 1u) & 7u;
    InterlockedCompareExchange(target[next], source[next], index + 7u, previous);
    InterlockedAdd(target[next], previous);
}
