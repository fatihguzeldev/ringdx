ByteAddressBuffer sources[4] : register(t3, space2);
RWByteAddressBuffer outputs[2] : register(u2, space1);
cbuffer Params : register(b0) { uint source; uint target; };
[shader("compute")]
[numthreads(4, 1, 1)]
void copy(uint id : SV_GroupIndex) {
    outputs[target].Store(id * 4, sources[NonUniformResourceIndex((source + id) & 3)].Load(0));
}
[shader("compute")]
[numthreads(1, 1, 1)]
void constantIndex() {
    outputs[0].Store(0, sources[2].Load(0));
}
