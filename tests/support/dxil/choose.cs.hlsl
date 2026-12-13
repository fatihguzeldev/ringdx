StructuredBuffer<uint> source : register(t0);
RWStructuredBuffer<uint> target : register(u0);
[numthreads(8,1,1)]
void main(uint3 id : SV_DispatchThreadID) {
    uint x = source[id.x];
    float y = (float)x * 1.5f;
    target[id.x] = y < 12.0f ? uint(y) : (x >> 1);
}
