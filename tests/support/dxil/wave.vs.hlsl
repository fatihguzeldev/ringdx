struct Vertex { float4 position : SV_Position; float4 color : COLOR; };
Vertex main(float4 pos : POSITION, float4 color : COLOR) {
    Vertex v = { pos, color };
    uint count = WaveActiveCountBits(true);
    uint index = WaveGetLaneIndex();
    // Two independent triangles, six active capture records, one wave.
    v.color.g = WaveActiveSum(color.g) / 6.0;
    v.color.r = WavePrefixSum(1u) == index && index < WaveGetLaneCount() ? color.r : 0.0;
    v.color.b = count == 6 && WaveActiveBallot(index < 3).x == 7 ? color.b * 0.5 : 0.0;
    return v;
}
