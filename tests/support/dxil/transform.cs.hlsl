StructuredBuffer<uint> source : register(t0);
RWStructuredBuffer<uint> target : register(u0);
[numthreads(1,1,1)]
void main(uint3 id : SV_DispatchThreadID) {
    target[id.x] = source[id.x] * 3u - 1u;
}
