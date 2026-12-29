cbuffer C : register(b0) { min16int4 c; };
min16int4 main(nointerpolation min16uint4 a : COLOR0) : SV_Target { return max(c,min16int4(a)); }
