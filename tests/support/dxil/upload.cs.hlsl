RWByteAddressBuffer dst : register(u0);
[numthreads(4, 1, 1)]
void main(uint id : SV_DispatchThreadID) { dst.Store(id * 4, id + 42); }
