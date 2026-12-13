//! Project large Texture2D load ranges onto a 1-based layer map and a
//! Texture2DArray. Zero means null, including reads past the captured map.
use super::*;

#[derive(Clone, Copy)]
pub(super) struct TextureArray {
    pub slot: u32,
    pub count: u32,
}

impl Registers {
    pub(crate) fn texture_array(&self, slot: u32) -> Option<(u32, u32)> {
        self.2
            .iter()
            .find(|a| slot == a.slot || slot == a.slot + 1)
            .map(|a| (a.slot, a.count))
    }
}

pub(super) fn is_2d(token: u32) -> bool {
    token & 0x00ff_ffff == 0x1858
}

impl TextureArray {
    pub(super) fn declare(self, result: &mut Vec<u32>, layout: u32) {
        result.extend([0x0400_00a2, 0x0010_7000, self.slot, 4]);
        result.extend([0x0400_4058, 0x0010_7000, self.slot + 1, layout]);
    }
}

pub(super) fn load(
    body: &mut Vec<u32>,
    start: usize,
    selector: arrays::Selector<'_>,
) -> Result<(), ShaderError> {
    let invalid = || ShaderError::invalid(selector.at, "invalid SM5.1 texture array load");
    let prefix = body.split_off(start);
    let header = extended_end(&prefix, 0).ok_or_else(invalid)?;
    let d = operand_end(&prefix, header).ok_or_else(invalid)?;
    if operand_end(&prefix, d) != Some(prefix.len()) {
        return Err(invalid());
    }
    let dst = &prefix[header..d];
    let mask = dst[0] & 0xf0;
    if prefix[0] & 0x00ff_ffff != 45
        || mask == 0
        || dst.len() != 2
        || !matches!(dst[0] & !0xf0, 0x0010_0002 | 0x0010_2002)
    {
        return Err(ShaderError::unsupported(
            selector.at,
            "SM5.1 texture array operation",
        ));
    }
    let mut extensions = prefix[1..header].to_vec();
    for ext in &mut extensions {
        match *ext & 63 {
            1 if *ext & (15 << 17) == 0 => {}
            2 if (*ext & 0x7fff_ffff) >> 6 == 3 => *ext = (*ext & 0x8000_0000) | (8 << 6) | 2,
            3 => {}
            _ => {
                return Err(ShaderError::unsupported(
                    selector.at,
                    "SM5.1 texture array controls",
                ));
            }
        }
    }
    let mut op = |code: u32, operands: &[&[u32]]| {
        let begin = body.len();
        body.push(code);
        for words in operands {
            body.extend_from_slice(words);
        }
        body[begin] |= ((body.len() - begin) as u32) << 24;
    };
    selector.fetch(&mut op, 0x10, false)?;
    let layer = selector.temps;
    let coord = layer + 1;
    let value = layer + 2;
    // Preserve x, y and the original mip in w. Replace z with the layer.
    op(54, &[&[0x0010_00b2, coord], &prefix[d..]]);
    op(
        30,
        &[&[0x0010_0042, coord, 0x0010_000a, layer, 0x4001, u32::MAX]],
    );
    let resource = 0x0010_7000 | (selector.operand[0] & 0xfff);
    op(
        prefix[0] & 0x80ff_ffff,
        &[
            &extensions,
            &[
                0x0010_0002 | mask,
                value,
                0x0010_0e46,
                coord,
                resource,
                selector.slot + 1,
            ],
        ],
    );
    op(
        55,
        &[dst, &[0x0010_000a, layer, 0x0010_0e46, value, 0x4001, 0]],
    );
    Ok(())
}
