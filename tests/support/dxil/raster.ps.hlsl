float4 main(float4 position : SV_Position, uint index : SV_SampleIndex,
            uint coverage : SV_Coverage) : SV_Target {
    float2 offset = GetRenderTargetSamplePosition(index);
    return float4(offset + 0.5, GetRenderTargetSampleCount() / 8.0,
                  (coverage >> index) & 1);
}
