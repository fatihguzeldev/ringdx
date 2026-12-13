StructuredBuffer<uint> source : register(t0);
RWStructuredBuffer<uint> result : register(u0);
struct Params { uint64_t2 rows[4]; };
ConstantBuffer<Params> tables[2] : register(b3);

[numthreads(8, 1, 1)]
void main(uint i : SV_GroupIndex) {
    uint index = (i ^ source[0]) & 7;
    uint64_t2 row = tables[NonUniformResourceIndex(index & 1)].rows[index >> 1];
    result[i] = uint(row.x) ^ uint(row.x >> 32) * 3 ^ uint(row.y) * 5 ^ uint(row.y >> 32) * 7;
}
