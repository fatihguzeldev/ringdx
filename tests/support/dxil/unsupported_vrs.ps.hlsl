// dxc -T ps_6_4 -E main -Qstrip_debug -Qstrip_reflect -Fo unsupported_vrs.ps.dxil unsupported_vrs.ps.hlsl
float4 main(uint rate : SV_ShadingRate) : SV_Target {
    return float4(rate, rate >> 2, rate & 3, 1);
}
