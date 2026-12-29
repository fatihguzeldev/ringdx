//! Web font packaging belongs to the font provider. Streams expose the
//! expanded SFNT without requiring that every face be opened first.
use super::{Error, FontFile, Result};

pub(crate) const MAX_FILE_BYTES: usize = 128 * 1024 * 1024;

fn word(data: &[u8], offset: usize) -> u32 {
    u32::from_be_bytes(data[offset..offset + 4].try_into().unwrap())
}

fn sum(data: &[u8]) -> u32 {
    data.chunks_exact(4)
        .fold(0u32, |total, part| total.wrapping_add(word(part, 0)))
}

fn woff1(bytes: &[u8], count: usize, expanded: usize) -> Result<Vec<u8>> {
    // Check the aggregate before any table can request a decompression buffer.
    let directory = bytes.get(44..44 + 20 * count).ok_or(Error::FILE_FORMAT)?;
    let mut total = 12 + count * 16;
    let mut previous = None;
    for row in directory.chunks_exact(20) {
        let tag = word(row, 0);
        let len = word(row, 12) as usize;
        if previous.is_some_and(|v| v >= tag)
            || len > MAX_FILE_BYTES
            || word(row, 8) as usize > len
            || (word(row, 4) as usize) < 44 + 20 * count
            || !word(row, 4).is_multiple_of(4)
        {
            return Err(Error::FILE_FORMAT);
        }
        total += len.next_multiple_of(4);
        if total > expanded {
            return Err(Error::FILE_FORMAT);
        }
        previous = Some(tag);
    }
    if total != expanded {
        return Err(Error::FILE_FORMAT);
    }
    let mut out = wuff::decompress_woff1_with_custom_z(bytes, &mut |data, len| {
        miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(data, len)
            .map_err(|_| "invalid WOFF table".into())
    })
    .map_err(|_| Error::FILE_FORMAT)?;
    let mut adjustment = None;
    for row in out[12..12 + 16 * count].chunks_exact(16) {
        let start = word(row, 8) as usize;
        let len = word(row, 12) as usize;
        let mut checksum = sum(&out[start..start + len.next_multiple_of(4)]);
        if &row[..4] == b"head" {
            if len < 12 {
                return Err(Error::FILE_FORMAT);
            }
            adjustment = Some(start + 8);
            checksum = checksum.wrapping_sub(word(&out, start + 8));
        }
        if checksum != word(row, 4) {
            return Err(Error::FILE_FORMAT);
        }
    }
    if let Some(i) = adjustment {
        out[i..i + 4].fill(0);
        let value = 0xb1b0_afbau32.wrapping_sub(sum(&out));
        out[i..i + 4].copy_from_slice(&value.to_be_bytes());
    }
    Ok(out)
}

impl FontFile {
    pub fn container_type(bytes: &[u8]) -> u32 {
        match bytes.get(..4) {
            Some(b"wOFF") => 1,
            Some(b"wOF2") => 2,
            _ => 0,
        }
    }

    pub fn unpack(kind: u32, bytes: &[u8]) -> Result<Self> {
        if !matches!(kind, 1 | 2) {
            return Err(Error::INVALID_ARGUMENT);
        }
        if !(44..=MAX_FILE_BYTES).contains(&bytes.len())
            || Self::container_type(bytes) != kind
            || word(bytes, 8) as usize != bytes.len()
        {
            return Err(Error::FILE_FORMAT);
        }
        let expanded = word(bytes, 16) as usize;
        let count = (word(bytes, 12) >> 16) as usize;
        if !(1..=4095).contains(&count) || !(12..=MAX_FILE_BYTES).contains(&expanded) {
            return Err(Error::FILE_FORMAT);
        }
        let out = if kind == 1 {
            woff1(bytes, count, expanded)?
        } else {
            if bytes.len() < 48 || word(bytes, 20) as usize > bytes.len() - 48 {
                return Err(Error::FILE_FORMAT);
            }
            // wuff bounds the Brotli output by the table directory (128 MiB)
            // and reverses glyf/loca and hmtx transforms before emitting SFNT.
            wuff::decompress_woff2(bytes).map_err(|_| Error::FILE_FORMAT)?
        };
        if out.len() > MAX_FILE_BYTES {
            return Err(Error::FILE_FORMAT);
        }
        let file = Self::new(out, 0);
        file.face_count()?;
        Ok(file)
    }
}

#[test]
fn bounded_containers_restore_a_padded_head_and_rebuild_the_checksum() {
    for kind in [1, 2] {
        let mut b = vec![0; 64];
        b[..4].copy_from_slice(if kind == 1 { b"wOFF" } else { b"wOF2" });
        b[5] = 1;
        b[13] = 1;
        b[19] = 84;
        if kind == 1 {
            let zip = miniz_oxide::deflate::compress_to_vec_zlib(&[0; 54], 6);
            b[44..48].copy_from_slice(b"head");
            b[51] = 64;
            b[55] = zip.len() as u8;
            b[59] = 54;
            b.extend(zip);
            b.resize(b.len().next_multiple_of(4), 0);
        } else {
            // A Brotli stream for 54 zero bytes, one untransformed head.
            b[23] = 11;
            b[48..61].copy_from_slice(&[1, 54, 31, 53, 0, 248, 39, 0, 194, 140, 0, 128, 1]);
        }
        let len = b.len() as u32;
        b[8..12].copy_from_slice(&len.to_be_bytes());
        assert_eq!(FontFile::container_type(&b), kind);
        let file = FontFile::unpack(kind, &b).unwrap();
        assert_eq!(file.bytes().len(), 84);
        assert_eq!(&file.bytes()[12..16], b"head");
        assert_eq!(sum(file.bytes()), 0xb1b0afba);
        if kind == 1 {
            b[63] = 1;
            assert_eq!(FontFile::unpack(kind, &b).err(), Some(Error::FILE_FORMAT));
            b[63] = 0;
            b[56] = 255;
            assert_eq!(FontFile::unpack(kind, &b).err(), Some(Error::FILE_FORMAT));
        }
        b[16] = 255;
        assert_eq!(FontFile::unpack(kind, &b).err(), Some(Error::FILE_FORMAT));
    }
}

#[test]
fn transformed_woff2_restores_composite_outlines_and_both_horizontal_bearings() {
    use crate::directwrite::FontFace;
    use crate::directwrite::{Glyph, GlyphRun};
    let data = include_bytes!("../../tests/support/fonts/probe.woff2");
    let plain = FontFace::from_bytes(
        include_bytes!("../../tests/support/fonts/probe.ttf").as_slice(),
        0,
    )
    .unwrap();
    let restored = FontFile::unpack(2, data).unwrap();
    assert_eq!(sum(restored.bytes()), 0xb1b0afba);
    let face = restored.face(0).unwrap();
    let ids = [2, 23, 25, 26];
    let mut advances = [0.; 4];
    face.design_advances(&ids, &mut advances).unwrap();
    assert_eq!(advances, [503., 524., 526., 527.]);
    for id in ids {
        let contours = |face| {
            GlyphRun {
                face,
                em_size: 1000.,
                bidi_level: 0,
                sideways: false,
                glyphs: vec![Glyph {
                    id,
                    ..Default::default()
                }],
            }
            .outline()
            .unwrap()
        };
        let got = contours(face.clone());
        assert!(!got.is_empty());
        assert_eq!(got, contours(plain.clone()));
    }
    for offset in [48, data.len() / 2] {
        let mut bad = data.to_vec();
        bad[offset] ^= 0xff;
        assert_eq!(FontFile::unpack(2, &bad).err(), Some(Error::FILE_FORMAT));
    }
    for kind in [1, 2] {
        let mut bad = data.to_vec();
        if kind == 1 {
            bad[..4].copy_from_slice(b"wOFF");
        }
        bad[16..20].copy_from_slice(&(MAX_FILE_BYTES as u32 + 1).to_be_bytes());
        assert_eq!(FontFile::unpack(kind, &bad).err(), Some(Error::FILE_FORMAT));
    }
}

#[test]
#[ignore = "expands two 128 MiB SFNTs in succession"]
fn full_size_faces_are_admitted_only_through_the_last_aligned_byte() {
    // Add an unknown table to the valid probe. Its compressed payload is
    // tiny, so rejection cannot rely on the size of the downloaded file.
    let plain = include_bytes!("../../tests/support/fonts/probe.ttf");
    let tables = (word(plain, 4) >> 16) as usize;
    let mut b = vec![0u8; 44 + 20 * (tables + 1)];
    b[..4].copy_from_slice(b"wOFF");
    b[4..8].copy_from_slice(&plain[..4]);
    b[12..14].copy_from_slice(&((tables + 1) as u16).to_be_bytes());
    let mut expanded = 12 + 16 * (tables + 1);
    for i in 0..=tables {
        let (tag, checksum, bytes, len) = if i == tables {
            let len = MAX_FILE_BYTES - expanded;
            let zip = miniz_oxide::deflate::compress_to_vec_zlib(&vec![0; len], 1);
            (u32::from_be_bytes(*b"zzzz"), 0, zip, len)
        } else {
            let row = &plain[12 + i * 16..];
            let len = word(row, 12) as usize;
            let start = word(row, 8) as usize;
            (
                word(row, 0),
                word(row, 4),
                plain[start..start + len].to_vec(),
                len,
            )
        };
        let fields = [
            tag,
            b.len() as u32,
            bytes.len() as u32,
            len as u32,
            checksum,
        ];
        let start = 44 + i * 20;
        for (dst, value) in b[start..start + 20].chunks_exact_mut(4).zip(fields) {
            dst.copy_from_slice(&value.to_be_bytes());
        }
        b.extend(bytes);
        b.resize(b.len().next_multiple_of(4), 0);
        expanded += len.next_multiple_of(4);
    }
    let len = b.len() as u32;
    b[8..12].copy_from_slice(&len.to_be_bytes());
    let last = 44 + 20 * tables;
    let pad = word(&b, last + 12);
    let start = word(&b, last + 4) as usize;
    for delta in [4i32, 0, -4] {
        let size = expanded as i32 + delta;
        b[16..20].copy_from_slice(&size.to_be_bytes());
        b[last + 12..last + 16].copy_from_slice(&(pad as i32 + delta).to_be_bytes());
        if delta > 0 {
            assert_eq!(FontFile::unpack(1, &b).err(), Some(Error::FILE_FORMAT));
            // The same oversized directory must fail with a forged smaller header.
            b[16..20].copy_from_slice(&(expanded as u32).to_be_bytes());
            assert_eq!(FontFile::unpack(1, &b).err(), Some(Error::FILE_FORMAT));
            continue;
        }
        if delta < 0 {
            let zip = miniz_oxide::deflate::compress_to_vec_zlib(&vec![0; pad as usize - 4], 1);
            b[last + 8..last + 12].copy_from_slice(&(zip.len() as u32).to_be_bytes());
            b.truncate(start);
            b.extend(zip);
            b.resize(b.len().next_multiple_of(4), 0);
            let len = b.len() as u32;
            b[8..12].copy_from_slice(&len.to_be_bytes());
        }
        let out = FontFile::unpack(1, &b).unwrap();
        assert_eq!(out.bytes().len(), size as usize);
        assert_eq!(out.face(0).unwrap().glyph_index('A'), 2);
        assert_eq!(sum(out.bytes()), 0xb1b0afba);
        println!("download={} expanded={size}", b.len());
    }
}
