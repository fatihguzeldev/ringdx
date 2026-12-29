cbuffer C : register(b0) { min16float4 c; }
min16float4 main(float4 position : SV_Position, min16float4 a : COLOR0) : SV_Target {
    return saturate(c + a);
}
