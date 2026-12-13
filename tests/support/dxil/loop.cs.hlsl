StructuredBuffer<uint> source : register(t0);
RWStructuredBuffer<uint> target : register(u0);

[numthreads(8,1,1)]
void main(uint3 id : SV_DispatchThreadID) {
    uint sum = 0;
    [loop] for (uint j = 0; j < id.x; j++) sum += source[j];
    target[id.x] = sum;
}
