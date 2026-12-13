float4 main(uint index : SV_SampleIndex) : SV_Target {
    return float4(WaveActiveSum(index + 1u), WaveGetLaneCount(), 0, 1);
}
