struct Payload { uint parent; uint add; };
StructuredBuffer<uint> widths : register(t0, space3);
groupshared Payload p;
[numthreads(1,1,1)]
void main(uint3 id : SV_GroupID) {
    uint n = widths[id.x];
    p.parent = id.x;
    p.add = 2 + id.x;
    DispatchMesh((n >> 30) * 3 + 1, n / 1000000000u, (id.y >> 14) * 2, p);
}
