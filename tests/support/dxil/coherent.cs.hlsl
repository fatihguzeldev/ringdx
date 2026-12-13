globallycoherent RWByteAddressBuffer raw : register(u1);
globallycoherent RWStructuredBuffer<uint> data : register(u2);
globallycoherent RWTexture2D<uint> image : register(u3);
[numthreads(1, 1, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    raw.Store(id.x * 4, id.x);
    data[id.x] = id.y;
    image[id.xy] = id.z;
    DeviceMemoryBarrier();
}
