struct Payload { uint parent; uint add; };
cbuffer Params : register(b5, space2) { uint bias; };
StructuredBuffer<uint> baseIndex : register(t0, space3);
groupshared Payload p;
[numthreads(1,1,1)]
void main(uint3 id: SV_GroupID) {
    p.parent = id.x;
    p.add = bias + baseIndex[id.x];
    DispatchMesh(min(id.x + 1, 2u), 1, 1, p);
}
