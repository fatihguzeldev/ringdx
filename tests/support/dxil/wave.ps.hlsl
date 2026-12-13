float4 main(float4 p : SV_Position) : SV_Target {
    uint lane = WaveGetLaneIndex();
    uint size = WaveGetLaneCount();
    uint active = WaveActiveCountBits(true);
    uint total = WaveActiveSum(1u);
    uint prefix = WavePrefixSum(1u);
    uint minimum = WaveActiveMin(lane);
    uint first = WaveReadLaneFirst(lane);
    uint4 vote = WaveActiveBallot(true);
    uint bits = countbits(vote.x) + countbits(vote.y) + countbits(vote.z) + countbits(vote.w);
    return float4(active == total && active == bits, first == minimum, lane < size && prefix < active, 1.0);
}
