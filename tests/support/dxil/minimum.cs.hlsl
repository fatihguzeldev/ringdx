StructuredBuffer<uint> source : register(t0);
RWStructuredBuffer<uint> target : register(u0);

[numthreads(8, 1, 1)]
void main(uint i : SV_GroupIndex) {
    min16uint x = min16uint(source[i]);
    min16int y = min16int(int(source[7 - i]) - 11);
    min16float z = min16float(x) * 0.5 + min16float(y);
    target[i] = asuint(float(saturate(z))) ^ (x * 10 + min16uint(y));
}
