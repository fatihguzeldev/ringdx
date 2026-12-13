struct Payload { uint parent; uint add; };
StructuredBuffer<uint> widths : register(t0, space3);
groupshared Payload p;
[numthreads(1,1,1)]
void main(uint3 id : SV_GroupID) {
    uint n = widths[id.x];
    p.parent = id.x;
    p.add = 2 + id.x;
    DispatchMesh(id.x == 0 ? 1 : n, id.y == 0 ? 3 : 5, 1, p);
}
