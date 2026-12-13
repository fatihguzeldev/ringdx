StructuredBuffer<uint> source : register(t0);
RWStructuredBuffer<uint> target : register(u0);

[numthreads(8,1,1)]
void main(uint3 id : SV_DispatchThreadID) {
    int x = (int(source[id.x]) - 10) * 13;
    int y = int(id.x) * 2 - 7;
    target[id.x] = asuint(x / y) ^ (asuint(x % y) << 8) ^ (source[id.x] / (id.x + 1u));
}
