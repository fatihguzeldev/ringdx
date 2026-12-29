struct Vertex { float4 position : SV_Position; float4 color : COLOR; };
Vertex main(float4 pos : POSITION, float4 color : COLOR) {
    Vertex v = { pos, color };
    uint count = WaveActiveCountBits(true);
    uint index = WaveGetLaneIndex();
    // The two triangles may straddle waves on a four-lane adapter.
    uint4 ballot = WaveActiveBallot(true);
    uint bits = countbits(ballot.x) + countbits(ballot.y) + countbits(ballot.z) + countbits(ballot.w);
    uint rank = WavePrefixSum(1u);
    v.color.g = WaveActiveSum(color.g) / float(count);
    v.color.r = rank <= index && index < WaveGetLaneCount() ? color.r : 0.0;
    v.color.b = bits == count && WaveActiveMax(rank) + 1 == count ? color.b * 0.5 : 0.0;
    return v;
}
