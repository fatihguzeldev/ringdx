Buffer<uint2> source : register(t0);
RWBuffer<uint2> target : register(u0);
[numthreads(4,1,1)]
void main(uint i : SV_GroupIndex) {
    uint n, count;
    source.GetDimensions(n);
    target.GetDimensions(count);
    target[i] = source[n - 1 - i].yx + uint2(count, 2*i);
}
