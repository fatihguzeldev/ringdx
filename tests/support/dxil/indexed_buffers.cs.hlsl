struct P { uint value; };
ConstantBuffer<P> data[2] : register(b21, space8);
StructuredBuffer<uint> inputs[2] : register(t17, space7);
RWStructuredBuffer<uint> outputs[2] : register(u13, space9);
[numthreads(2,1,1)] void main(uint i : SV_GroupIndex) {
    uint x = inputs[NonUniformResourceIndex(i)][0];
    uint y = data[NonUniformResourceIndex(i)].value;
    outputs[NonUniformResourceIndex(i)][0] = x + y;
}
