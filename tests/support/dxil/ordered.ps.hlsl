RasterizerOrderedByteAddressBuffer raw : register(u1);
RasterizerOrderedStructuredBuffer<uint> data : register(u2);
RasterizerOrderedTexture2D<uint> image : register(u3);
float4 main(float4 p : SV_Position) : SV_Target {
    uint2 pixel = uint2(p.xy);
    uint n = raw.Load(0) + 1;
    raw.Store(0, n);
    data[0] = data[0] + n;
    image[pixel] = image[pixel] + n;
    return float4(1, 0, 0, 1);
}
