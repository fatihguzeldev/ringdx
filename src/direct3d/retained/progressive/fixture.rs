fn word(dst: &mut Vec<u8>, n: u32) {
    dst.extend(n.to_le_bytes());
}
fn short(dst: &mut Vec<u8>, n: u16) {
    dst.extend(n.to_le_bytes());
}
fn floats(dst: &mut Vec<u8>, v: &[f32]) {
    for &x in v {
        word(dst, x.to_bits());
    }
}

// Original open triangle with a boundary split followed by a two-face split.
// The little-endian fields and binary token framing match the SDK pm_*.x files.
pub fn payload(texture: &str) -> Vec<u8> {
    let mut b = Vec::new();
    for x in [5, 5, 4, 1, if texture.is_empty() { 1 } else { 2 }, 3, 4] {
        word(&mut b, x);
    }
    floats(&mut b, &[0., 0., 0., 1., 1., 1.]);
    b.extend([0; 20]);
    for (total, first) in [(4, 1.), (5, 3.)] {
        short(&mut b, 2);
        word(&mut b, total);
        word(&mut b, 3);
        floats(&mut b, &[first]);
        word(&mut b, 5);
        floats(&mut b, &[total as f32]);
    }
    b.extend([0; 8]);
    for x in [3, 3, 1, 1] {
        word(&mut b, x);
    }
    b.extend([0; 16]);
    floats(
        &mut b,
        &[0.2, 0.3, 0.4, 1., 16., 1., 1., 1., 1., 0., 0., 0., 1.],
    );
    b.extend(texture.as_bytes());
    b.push(0);
    short(&mut b, 0);
    for i in 0..3 {
        word(&mut b, i);
    }
    for i in 0..3 {
        word(&mut b, i);
        floats(&mut b, &[0., 0., 1., 0., 0.]);
    }
    floats(&mut b, &[0., 0., 0., 1., 0., 0., 0., 1., 0.]);
    for (offset, code, large, small) in [
        (1, 0x01a8, [0., 0., 1.], [0.125, 0., 0.]),
        (2, 0x03d8, [1., 0., 0.], [0., 0., 0.]),
    ] {
        word(&mut b, 0);
        short(&mut b, offset);
        short(&mut b, code);
        floats(&mut b, &large);
        floats(&mut b, &small);
        floats(&mut b, &[0., 0., 0., 0.25, 0.5]);
    }
    b
}
pub fn wrap(data: &[u8], framed: bool) -> Vec<u8> {
    let mut v = b"xof 0303bin 0032".to_vec();
    fn name(v: &mut Vec<u8>, s: &str) {
        short(v, 1);
        word(v, s.len() as u32);
        v.extend(s.as_bytes());
    }
    name(&mut v, "Header");
    short(&mut v, 10);
    short(&mut v, 6);
    for n in [3, 1, 0, 0] {
        word(&mut v, n);
    }
    short(&mut v, 11);
    if framed {
        name(&mut v, "Frame");
        name(&mut v, "Room");
        short(&mut v, 10);
    }
    name(&mut v, "ProgressiveMesh");
    name(&mut v, "Fan");
    short(&mut v, 10);
    name(&mut v, "InlineData");
    short(&mut v, 10);
    short(&mut v, 10);
    short(&mut v, 54);
    name(&mut v, "pmxtox");
    short(&mut v, 11);
    short(&mut v, 254);
    let address = v.len();
    v.extend([0; 8]);
    v.extend((data.len() as u64).to_le_bytes());
    if framed {
        let mime = b"X-File/progressive-mesh";
        short(&mut v, mime.len() as u16);
        v.extend(mime);
    } else {
        short(&mut v, 0);
    }
    short(&mut v, 11);
    short(&mut v, 11);
    if framed {
        short(&mut v, 11);
    }
    short(&mut v, 55);
    let n = v.len() as u64;
    v[address..address + 8].copy_from_slice(&n.to_le_bytes());
    v.extend(data);
    v
}
