float4 main(float4 p : SV_Position) : SV_Target {
    uint value = (uint(p.x) & 1) + 2 * (uint(p.y) & 1);
    float f = float(value);
    return float4(QuadReadAcrossX(value), QuadReadAcrossY(f),
                  QuadReadAcrossDiagonal(value), QuadReadLaneAt(f, 2)) / 4;
}
