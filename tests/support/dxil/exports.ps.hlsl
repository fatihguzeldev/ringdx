struct Result {
    float4 color : SV_Target;
    float depth : SV_DepthGreaterEqual;
    uint coverage : SV_Coverage;
    uint stencil : SV_StencilRef;
};
Result main(centroid noperspective float4 p : SV_Position) {
    Result result = {float4(1, 0, 0, 1), max(p.z, 0.75), 5, 37};
    return result;
}
