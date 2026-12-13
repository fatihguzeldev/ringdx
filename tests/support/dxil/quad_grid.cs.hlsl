StructuredBuffer<uint> data : register(t0);
RWStructuredBuffer<uint> result : register(u0);
[numthreads(4,2,1)]
void main(uint i : SV_GroupIndex) {
    uint v = data[i];
    result[i] = QuadReadAcrossX(v) ^ (QuadReadAcrossY(v) << 4)
        ^ (QuadReadAcrossDiagonal(v) << 8) ^ (QuadReadLaneAt(v, 2) << 12)
        ^ (WaveGetLaneIndex() << 20);
}
