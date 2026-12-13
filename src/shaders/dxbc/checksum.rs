//! DXBC hashes the bytes following its digest. It uses MD5 compression but
//! places a bit count at the front of the final block and a second count at
//! its end. See DirectXShaderCompiler's DxilHash::ComputeHashRetail.
use super::{MAX_CONTAINER_BYTES, ShaderError};

pub(crate) fn root_container(part: &[u8]) -> Result<Vec<u8>, ShaderError> {
    const HEADER: usize = 44;
    if !part.len().is_multiple_of(4) || part.len() > MAX_CONTAINER_BYTES - HEADER {
        return Err(ShaderError::invalid(0, "invalid RTS0 length"));
    }
    let mut bytes = Vec::with_capacity(HEADER + part.len());
    bytes.extend_from_slice(b"DXBC");
    bytes.resize(20, 0);
    for v in [1, (HEADER + part.len()) as u32, 1, 36] {
        bytes.extend(v.to_le_bytes());
    }
    bytes.extend_from_slice(b"RTS0");
    bytes.extend((part.len() as u32).to_le_bytes());
    bytes.extend_from_slice(part);
    let digest = checksum(&bytes[20..]);
    bytes[4..20].copy_from_slice(&digest);
    Ok(bytes)
}

fn checksum(bytes: &[u8]) -> [u8; 16] {
    let mut state = [0x6745_2301, 0xefcd_ab89, 0x98ba_dcfe, 0x1032_5476];
    let (blocks, rest) = bytes.as_chunks::<64>();
    for block in blocks {
        compress(&mut state, block);
    }
    let mut last = [0u8; 64];
    if rest.len() >= 56 {
        last[..rest.len()].copy_from_slice(rest);
        last[rest.len()] = 0x80;
        compress(&mut state, &last);
        last.fill(0);
    } else {
        last[4..4 + rest.len()].copy_from_slice(rest);
        last[4 + rest.len()] = 0x80;
    }
    let size = bytes.len() as u32;
    last[..4].copy_from_slice(&(size << 3).to_le_bytes());
    last[60..].copy_from_slice(&(size << 1 | 1).to_le_bytes());
    compress(&mut state, &last);
    let mut digest = [0u8; 16];
    for (out, value) in digest.chunks_exact_mut(4).zip(state) {
        out.copy_from_slice(&value.to_le_bytes());
    }
    digest
}

fn compress(state: &mut [u32; 4], block: &[u8; 64]) {
    const ROTATIONS: [[u32; 4]; 4] = [
        [7, 12, 17, 22],
        [5, 9, 14, 20],
        [4, 11, 16, 23],
        [6, 10, 15, 21],
    ];
    // RFC 1321 T[i] = floor(2^32 * abs(sin(i+1))).
    const T: [u32; 64] = [
        0xd76aa478, 0xe8c7b756, 0x242070db, 0xc1bdceee, 0xf57c0faf, 0x4787c62a, 0xa8304613,
        0xfd469501, 0x698098d8, 0x8b44f7af, 0xffff5bb1, 0x895cd7be, 0x6b901122, 0xfd987193,
        0xa679438e, 0x49b40821, 0xf61e2562, 0xc040b340, 0x265e5a51, 0xe9b6c7aa, 0xd62f105d,
        0x2441453, 0xd8a1e681, 0xe7d3fbc8, 0x21e1cde6, 0xc33707d6, 0xf4d50d87, 0x455a14ed,
        0xa9e3e905, 0xfcefa3f8, 0x676f02d9, 0x8d2a4c8a, 0xfffa3942, 0x8771f681, 0x6d9d6122,
        0xfde5380c, 0xa4beea44, 0x4bdecfa9, 0xf6bb4b60, 0xbebfbc70, 0x289b7ec6, 0xeaa127fa,
        0xd4ef3085, 0x4881d05, 0xd9d4d039, 0xe6db99e5, 0x1fa27cf8, 0xc4ac5665, 0xf4292244,
        0x432aff97, 0xab9423a7, 0xfc93a039, 0x655b59c3, 0x8f0ccc92, 0xffeff47d, 0x85845dd1,
        0x6fa87e4f, 0xfe2ce6e0, 0xa3014314, 0x4e0811a1, 0xf7537e82, 0xbd3af235, 0x2ad7d2bb,
        0xeb86d391,
    ];
    let mut v = *state;
    for (i, &constant) in T.iter().enumerate() {
        let [a, b, c, d] = v;
        let (f, word) = match i / 16 {
            0 => ((b & c) | (!b & d), i),
            1 => ((d & b) | (!d & c), 5 * i + 1),
            2 => (b ^ c ^ d, 3 * i + 5),
            _ => (c ^ (b | !d), 7 * i),
        };
        let offset = word % 16 * 4;
        let x = u32::from_le_bytes(block[offset..offset + 4].try_into().unwrap());
        let rotated = a
            .wrapping_add(f)
            .wrapping_add(x)
            .wrapping_add(constant)
            .rotate_left(ROTATIONS[i / 16][i % 4]);
        v = [d, b.wrapping_add(rotated), b, c];
    }
    for (sum, h) in state.iter_mut().zip(v) {
        *sum = sum.wrapping_add(h);
    }
}

#[test]
fn compiler_generated_container_hashes() {
    for code in [
        &include_bytes!("../../../tests/support/dxil/tint.ps.dxil")[..],
        &include_bytes!("../../../tests/support/dxil/upload.cs.dxil")[..],
    ] {
        assert_eq!(checksum(&code[20..]), code[4..20]);
    }
}
