StructuredBuffer<uint> source : register(t0);
RWStructuredBuffer<uint> target : register(u0);

[numthreads(8,1,1)]
void main(uint lane : SV_GroupIndex) {
    uint i = lane, value = 0;
    [loop] while (true) {
        uint v = source[i & 7];
        if (v == 9) break;
        value = value * 3 + v;
        i++;
    }
    target[lane] = value;
}
