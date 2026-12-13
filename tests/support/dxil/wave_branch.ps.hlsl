float4 main(float4 p : SV_Position) : SV_Target {
    uint lane = WaveGetLaneIndex();
    uint tag = uint(p.x) & 1;
    uint n = WaveActiveCountBits(tag == 0);
    uint other = WaveActiveCountBits(tag != 0);
    uint first;
    bool valid;
    uint count;
    if (tag == 0) {
        count = WaveActiveSum(1u);
        first = WaveReadLaneFirst(tag);
        valid = WaveActiveMax(tag) == 0;
    } else {
        count = WaveActiveCountBits(true);
        first = WaveReadLaneAt(tag, lane);
        valid = WaveActiveMin(tag) == 1;
    }
    return float4(count == (tag == 0 ? n : other),
                  first == tag, valid, count != 0);
}
