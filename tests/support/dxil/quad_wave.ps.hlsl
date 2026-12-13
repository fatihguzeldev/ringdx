float4 main(float4 p : SV_Position) : SV_Target {
    uint value = (uint(p.x) & 1) + 2 * (uint(p.y) & 1);
    uint lane = WaveActiveMax(2u);
    return float4(QuadReadAcrossX(value), QuadReadAcrossY(value),
                  QuadReadAcrossDiagonal(value), QuadReadLaneAt(value, lane)) / 4;
}
