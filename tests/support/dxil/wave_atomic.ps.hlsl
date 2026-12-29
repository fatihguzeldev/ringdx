RWByteAddressBuffer result : register(u0);
[earlydepthstencil]
float4 main(float4 pos : SV_Position, float4 color : COLOR, uint sample : SV_SampleIndex) : SV_Target {
    uint2 xy = uint2(pos.xy);
    if (xy.y == 0) {
        uint previous;
        result.InterlockedAdd(4 * xy.x, sample + 1, previous);
        uint sum = WaveActiveSum(previous + 1);
        uint count = WaveActiveCountBits(color.g == 1.0);
        result.Store(16 + 4 * xy.x, sum == count ? asuint(color.b) : 0u);
    }
    return color;
}
