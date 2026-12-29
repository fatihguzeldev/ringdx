StructuredBuffer<uint> source : register(t0);
RWStructuredBuffer<uint> target : register(u0);
[numthreads(8,1,1)]
void main(uint i : SV_GroupIndex) {
    min16int x = min16int(int(source[i]) - 11);
    min16float y = min16float(x) * 0.5;
    target[i] = asuint(float(WaveActiveSum(y))) ^ uint(WaveActiveMin(x));
}
