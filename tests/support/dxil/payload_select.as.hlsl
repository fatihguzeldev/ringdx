struct Payload { uint parent; uint add; };
groupshared Payload p;
[numthreads(1,1,1)]
void main(uint3 id: SV_GroupID) {
    p.parent = id.x;
    p.add = 2 + id.x;
    uint count = id.x == 0 ? 1 : (id.x - 1) % 3 + 2;
    DispatchMesh(count, 1, 1, p);
}
