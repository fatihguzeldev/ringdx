struct Payload { uint parent; uint add; };
groupshared Payload p;
[numthreads(1,1,1)]
void main(uint3 id: SV_GroupID) {
    p.parent = id.x;
    p.add = 2 + id.x;
    DispatchMesh(id.x + 1, 1, 1, p);
}
