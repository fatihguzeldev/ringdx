AppendStructuredBuffer<uint> outData : register(u0);
[numthreads(1,1,1)]
void main() { outData.Append(42); }
