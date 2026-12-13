// Stencil export selects compute rasterization even on subgroup adapters.
float4 main(float4 p : SV_Position, out uint stencil : SV_StencilRef) : SV_Target {
    uint x = uint(p.x), y = uint(p.y);
    uint lane = (x & 1) + 2 * (y & 1);
    if (lane == 0 && x < 12 && y < 6) discard;
    uint mask = x == 12 ? (y == 6 ? 1 : 5) : (y == 6 ? 3 : 14);
    uint4 ballot = WaveActiveBallot(true);
    uint rank = countbits(mask & ((1u << lane) - 1));
    uint first = WaveReadLaneFirst(lane);
    uint total = WaveActiveSum(1u);
    float product = WavePrefixProduct(2.0f);
    bool parity = WaveActiveBitOr(1u << lane) == mask;
    bool order = first == firstbitlow(mask) && WavePrefixCountBits(true) == rank;
    bool quad = QuadReadAcrossX(lane) == (lane ^ 1);
    stencil = mask;
    return float4(WaveGetLaneCount() == 4 && WaveGetLaneIndex() == lane && quad,
                  all(ballot == uint4(mask, 0, 0, 0)) && total == countbits(mask),
                  order && product == float(1u << rank), parity);
}
