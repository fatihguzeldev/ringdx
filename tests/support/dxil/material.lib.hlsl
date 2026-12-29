[shader("vertex")]
float4 position(float4 pos : POSITION) : SV_Position { return pos; }
[shader("pixel")]
float4 red() : SV_Target { return float4(1,0,0,1); }
[shader("pixel")]
float4 green() : SV_Target { return float4(0,1,0,1); }
cbuffer Material : register(b1) { float4 tint; };
[shader("pixel")]
float4 tinted() : SV_Target { return tint; }

struct Vertex { float4 pos : SV_Position; };
[shader("geometry")]
[maxvertexcount(3)]
void relay(triangle Vertex src[3], inout TriangleStream<Vertex> dst) {
    [unroll] for (uint i=0; i<3; ++i) dst.Append(src[i]);
    dst.RestartStrip();
}

RWByteAddressBuffer dst : register(u0);
[shader("compute")]
[numthreads(4, 1, 1)]
void write(uint id : SV_DispatchThreadID) { dst.Store(id * 4, id + 42); }
