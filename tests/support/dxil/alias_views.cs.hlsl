RWByteAddressBuffer a : register(u0);
RWStructuredBuffer<uint> b : register(u1);
RWByteAddressBuffer c : register(u2);
RWByteAddressBuffer d : register(u3);

[numthreads(1, 1, 1)]
void main() {
    // A, B and C cover bytes [8,20), [4,16) and [12,24).
    // D starts at byte 28. B[3] must not expose C's second word.
    a.Store(0, 41);
    b[2] = b[1] + 1;
    c.Store(4, c.Load(0) + 1);
    c.Store(8, a.Load(8) + 1);
    d.Store(0, b[2] + a.Load(8) + b[3]);
}
