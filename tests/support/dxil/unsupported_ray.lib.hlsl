// dxc -T lib_6_3 -Qstrip_debug -Qstrip_reflect -Fo unsupported_ray.lib.dxil unsupported_ray.lib.hlsl
RWByteAddressBuffer result : register(u0);
[shader("raygeneration")]
void RayGen() { result.Store(0, DispatchRaysIndex().x + 42); }
