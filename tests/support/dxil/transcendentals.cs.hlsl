StructuredBuffer<uint> source : register(t0);
RWStructuredBuffer<uint> target : register(u0);

uint quantize(float x) {
    return uint(round(4.0f * x) + 5.0f);
}

[numthreads(8, 1, 1)]
void main(uint i : SV_GroupIndex) {
    float x = (float(source[i]) - 10.0f) * (5.0f / 64.0f);
    target[i] = quantize(tan(x)) | (quantize(acos(x)) << 4) |
                (quantize(asin(x)) << 8) | (quantize(atan(x)) << 12) |
                (quantize(cosh(x)) << 16) | (quantize(sinh(x)) << 20) |
                (quantize(tanh(x)) << 24);
}
