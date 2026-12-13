Texture1D<float> ramp : register(t0);
Texture1DArray<float> lines : register(t1);
Texture3D<float> volume : register(t2);
TextureCube<float> sky : register(t3);
TextureCubeArray<float> skies : register(t4);
SamplerState s : register(s0);
RWTexture2DArray<float> result : register(u0);
[numthreads(1,1,1)]
void main(uint3 id : SV_DispatchThreadID) {
    uint w,n,m;
    lines.GetDimensions(0,w,n,m);
    float a = ramp.Load(int2(8,0),-8) + lines.Load(int3(-7,n-1,0),7);
    float b = volume.Load(int4(-1,1,0,0),int3(1,-1,1)) + volume.SampleLevel(s, float3(0.5,0.5,0.25),0,int3(0,0,1));
    float c = sky.SampleLevel(s,float3(1,0,0),0) + skies.SampleLevel(s,float4(1,0,0,1),0);
    result[id] = a+b+c;
}
