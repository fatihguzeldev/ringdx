StructuredBuffer<uint> source : register(t0);
RWStructuredBuffer<uint> target : register(u0);
[numthreads(8,1,1)]
void main(uint i : SV_GroupIndex) {
    uint n, width, count, stride;
    source.GetDimensions(n, width);
    target.GetDimensions(count, stride);
    target[i] = n ^ (width << 8) ^ (count << 16) ^ (stride << 24) ^ source[n - 1 - i];
}
