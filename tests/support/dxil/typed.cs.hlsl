Texture2D<uint> source : register(t0);
RWTexture2D<uint> target : register(u0);
[numthreads(8,1,1)]
void main(uint3 id : SV_DispatchThreadID) {
    target[id.xy] = source.Load(uint3(id.xy,0)) + id.x;
}
