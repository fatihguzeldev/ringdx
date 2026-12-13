float4 main(float4 p : SV_Position) : SV_Target {
    uint steps = uint(p.x) & 3;
    uint n1 = WaveActiveCountBits(steps >= 1);
    uint n2 = WaveActiveCountBits(steps >= 2);
    uint n3 = WaveActiveCountBits(steps >= 3);
    uint sum = 0;
    [loop] for (uint i = 0; i < steps; ++i) {
        sum += WaveActiveSum(1u);
    }
    uint expected = (steps >= 1 ? n1 : 0) + (steps >= 2 ? n2 : 0) + (steps >= 3 ? n3 : 0);
    return float4(sum == expected, WaveActiveAllTrue(sum == expected), 1, 1);
}
