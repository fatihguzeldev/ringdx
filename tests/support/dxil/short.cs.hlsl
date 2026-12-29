StructuredBuffer<uint> source : register(t0);
RWStructuredBuffer<uint> target : register(u0);
[numthreads(8, 1, 1)]
void main(uint i : SV_GroupIndex) {
    min16int a = min16int(int(source[i]) - 9);
    min16int b = min16int(int(source[7-i]) - 5);
    min16uint x = min16uint(source[i]);
    [loop] for (uint j=0; j<x; j++) a = max(a - min16int(j), min16int(-123));
    min16int mul = min16int(a * b);
    min16int q = min16int((mul>>1) + min16int(5));
    target[i] = asuint(int(q)) ^ uint(min16uint(mul)) ^ uint(a < b);
}
