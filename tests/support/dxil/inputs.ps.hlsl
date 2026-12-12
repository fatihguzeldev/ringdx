Texture2D<float4> image : register(t0);
SamplerState linearSampler : register(s0);
cbuffer Paint : register(b0) { float4 tint; };
float4 main(float4 pos : SV_Position, float2 uv : TEXCOORD) : SV_Target { return image.Sample(linearSampler, uv) * tint; }
