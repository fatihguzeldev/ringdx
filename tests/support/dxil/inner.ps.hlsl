[earlydepthstencil]
float4 main(uint inner : SV_InnerCoverage) : SV_Target {
    return float4(inner, 0, 0, 1);
}
