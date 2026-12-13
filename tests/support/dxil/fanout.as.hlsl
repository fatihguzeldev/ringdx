struct Payload { uint parent; uint add; };
StructuredBuffer<uint> widths : register(t0, space3);
RWStructuredBuffer<uint> visits : register(u0, space1);
groupshared Payload p;
[numthreads(1,1,1)]
void main(uint3 id : SV_GroupID) {
    InterlockedAdd(visits[id.x], 1);
    p.parent = id.x;
    p.add = 2 + id.x;
    DispatchMesh(widths[id.x], 1, 1, p);
}
