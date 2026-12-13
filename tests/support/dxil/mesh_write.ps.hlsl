RWByteAddressBuffer result : register(u0);
float4 main(float4 pos : SV_Position, float4 color : COLOR) : SV_Target {
    uint2 xy = uint2(pos.xy);
    if (xy.y == 0) result.Store(4 * xy.x, asuint(color.z));
    return color * float4(0.5, 0.25, 1, 1);
}
