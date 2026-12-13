StructuredBuffer<uint4> source : register(t0);
RWStructuredBuffer<uint4> target : register(u0);

[numthreads(2,1,1)]
void main(uint i : SV_GroupIndex) {
    target[i] = source[i].wywy;
}
