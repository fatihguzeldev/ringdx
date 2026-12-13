Texture2D<uint> source : register(t0);
RWTexture2D<uint> target : register(u0);
[numthreads(8,1,1)]
void main(uint3 id : SV_DispatchThreadID) {
    uint w, h, mips, dw, dh;
    source.GetDimensions(0, w, h, mips);
    target.GetDimensions(dw, dh);
    target[id.xy] = source.Load(uint3(id.xy,0)) + id.x + w + h * 16 + mips * 256 + dw * 4096 + dh * 65536;
}
