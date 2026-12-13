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
