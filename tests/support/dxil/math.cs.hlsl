StructuredBuffer<uint> source : register(t0);
RWStructuredBuffer<uint> target : register(u0);

[numthreads(8,1,1)]
void main(uint3 id : SV_DispatchThreadID) {
    uint x = source[id.x];
    float f = float(x) * 0.25f;
    float a = abs(f - 2.25f);
    float b = round(sqrt(float(x)) * 16.f);
    float c = dot(float2(a, b), float2(floor(f), ceil(f)));
    target[id.x] = (uint)(4.f * c + frac(f) * 4.f);
}
