StructuredBuffer<uint4> source : register(t0);
RWStructuredBuffer<uint4> target : register(u0);

[numthreads(2,1,1)]
void main(uint i : SV_GroupIndex) {
    uint4 v = source[i];
    target[i] = v.wzyx + uint4(10, 20, 30, 40);
}
