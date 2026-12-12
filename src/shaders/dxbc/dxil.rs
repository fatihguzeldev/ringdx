//! DXIL containers carry LLVM bitcode, including their own program header.
use super::{ShaderError, container::Chunk};
mod bitcode;

type Result<T> = std::result::Result<T, ShaderError>;

fn decode(chunk: Chunk<'_>) -> Result<(u32, Vec<bitcode::Record>)> {
    let invalid = || ShaderError::invalid(chunk.offset, "invalid DXIL program header");
    let model = chunk.word(0)?;
    if chunk.bytes.get(8..12) != Some(b"DXIL")
        || !chunk.bytes.len().is_multiple_of(4)
        || chunk.word(4)? as usize != chunk.bytes.len() / 4
    {
        return Err(invalid());
    }
    if !matches!(model >> 16, 0 | 1 | 5) || model & 0xffff != 0x60 || chunk.word(12)? != 0x100 {
        return Err(ShaderError::unsupported(
            chunk.offset,
            "DXIL stage or version",
        ));
    }
    let start = (chunk.word(16)? as usize)
        .checked_add(8)
        .ok_or_else(invalid)?;
    if start < 24
        || !start.is_multiple_of(4)
        || start.checked_add(chunk.word(20)? as usize) != Some(chunk.bytes.len())
    {
        return Err(invalid());
    }
    Ok((
        model >> 16,
        bitcode::parse(&chunk.bytes[start..], chunk.offset + start)?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    // Microsoft DXC 1.10 b6a4228f9. Each adjacent .hlsl was compiled with
    // -E main -T <stage>_6_0 -Qstrip_debug -Qstrip_reflect -Fo <name>.dxil.
    macro_rules! fixture {
        ($name:literal) => {
            include_bytes!(concat!("../../../tests/support/dxil/", $name, ".dxil")).as_slice()
        };
    }

    #[test]
    fn decode_dxc_modules_and_reject_damaged_block_lengths() {
        for (stage, bytes) in [
            (0, fixture!("constant.ps")),
            (1, fixture!("passthrough.vs")),
            (0, fixture!("tint.ps")),
            (0, fixture!("inputs.ps")),
            (5, fixture!("upload.cs")),
        ] {
            let offset = bytes.windows(4).position(|tag| tag == b"DXIL").unwrap() + 8;
            let mut data = bytes[offset..].to_vec();
            let (kind, records) = decode(Chunk {
                bytes: &data,
                offset,
            })
            .unwrap();
            assert_eq!(kind, stage);
            assert!(records.iter().any(|r| r.block == 12
                && r.code == 34
                && !r.args.is_empty()
                && r.offset >= offset));
            data[32..36].fill(255);
            assert!(
                decode(Chunk {
                    bytes: &data,
                    offset
                })
                .is_err()
            );
            data[16..20].fill(255);
            assert!(
                decode(Chunk {
                    bytes: &data,
                    offset
                })
                .is_err()
            );
        }
    }
}
