use super::super::{
    Error, Host, Interface, Object, Process, Result,
    memory::{self, Arguments},
    states::{blend_factor, blend_operation, encode_blend, encode_blend_factor, parse_blend},
};
use crate::{
    direct3d11::{BlendDesc, BlendState, BlendTargetsDesc, Device},
    graphics::{
        BlendFactor,
        programmable::{Blend, BlendOp},
    },
};

const BASE_BYTES: usize = 68;
const VERSION1_BYTES: usize = 264;

fn read_base(bytes: &[u8; BASE_BYTES]) -> Result<BlendTargetsDesc> {
    let word = |offset| memory::at_u32(bytes, offset);
    let enabled = std::array::from_fn::<_, 8, _>(|slot| word(4 + slot * 4) != 0);
    let masks = &bytes[60..68];
    if masks.iter().any(|&mask| mask & !0xf != 0) {
        return Err(Error::INVALID_ARGUMENT);
    }
    let equation = if enabled.contains(&true) {
        let blend = |offset| -> Result<Blend> {
            Ok(Blend {
                source: blend_factor(word(offset))?,
                destination: blend_factor(word(offset + 4))?,
                op: blend_operation(word(offset + 8))?,
            })
        };
        Some([blend(36)?, blend(48)?])
    } else {
        None
    };
    let targets = std::array::from_fn(|slot| BlendDesc {
        blend: if enabled[slot] { equation } else { None },
        write_mask: masks[slot],
    });
    Ok(BlendTargetsDesc {
        alpha_to_coverage: word(0) != 0,
        independent: targets[1..].iter().any(|target| target != &targets[0]),
        targets,
    })
}

fn project_base(desc: BlendTargetsDesc) -> [u8; BASE_BYTES] {
    let targets = if desc.independent {
        desc.targets
    } else {
        [desc.targets[0]; 8]
    };
    let default = Blend {
        source: BlendFactor::One,
        destination: BlendFactor::Zero,
        op: BlendOp::Add,
    };
    let equation = targets
        .iter()
        .find_map(|target| target.blend)
        .unwrap_or([default; 2]);
    let mut bytes = [0; BASE_BYTES];
    bytes[..4].copy_from_slice(&u32::from(desc.alpha_to_coverage).to_le_bytes());
    for (slot, target) in targets.iter().enumerate() {
        bytes[4 + slot * 4..8 + slot * 4]
            .copy_from_slice(&u32::from(target.blend.is_some()).to_le_bytes());
        bytes[60 + slot] = target.write_mask;
    }
    for (slot, blend) in equation.into_iter().enumerate() {
        let offset = 36 + slot * 12;
        let values = [
            encode_blend_factor(blend.source),
            encode_blend_factor(blend.destination),
            blend.op as u32 + 1,
        ];
        for (word, bytes) in values
            .into_iter()
            .zip(bytes[offset..offset + 12].chunks_exact_mut(4))
        {
            bytes.copy_from_slice(&word.to_le_bytes());
        }
    }
    bytes
}

fn normalize_bool(raw: &mut [u8]) {
    let value = u32::from(raw.iter().any(|&byte| byte != 0));
    raw.copy_from_slice(&value.to_le_bytes());
}

impl Process {
    pub(super) fn d3d10_create_blend(
        &mut self,
        host: &mut impl Host,
        device: &Device,
        args: Arguments<'_>,
        revision1: bool,
    ) -> Result<u64> {
        args.count(2)?;
        if args[1] != 0 {
            memory::validate_output(host, args[1], memory::pointer_bytes(host))?;
        }
        let blend = if revision1 {
            let mut raw = memory::read::<VERSION1_BYTES>(host, args[0])?;
            let desc = parse_blend(&raw, false)?.0;
            normalize_bool(&mut raw[..4]);
            normalize_bool(&mut raw[4..8]);
            for row in raw[8..].chunks_exact_mut(32) {
                normalize_bool(&mut row[..4]);
                row[29..].fill(0);
            }
            device.create_d3d10_blend_state(desc, &raw)?
        } else {
            let mut raw = memory::read::<BASE_BYTES>(host, args[0])?;
            let desc = read_base(&raw)?;
            for word in raw[..36].chunks_exact_mut(4) {
                normalize_bool(word);
            }
            device.create_d3d10_blend_state(desc, &raw)?
        };
        if args[1] == 0 {
            return Ok(1);
        }
        self.output(host, args[1], Object::Blend(blend), Interface::BlendState)?;
        Ok(0)
    }

    pub(super) fn d3d10_blend_desc(
        &self,
        host: &mut impl Host,
        blend: &BlendState,
        args: Arguments<'_>,
        revision1: bool,
    ) -> Result<u64> {
        args.count(1)?;
        let size = if revision1 {
            VERSION1_BYTES
        } else {
            BASE_BYTES
        };
        if let Some(raw) = blend.d3d10_desc().filter(|raw| raw.len() == size) {
            return memory::bytes(host, args[0], raw);
        }
        if revision1 {
            memory::bytes(
                host,
                args[0],
                &encode_blend(blend.targets_desc(), false, None),
            )
        } else {
            memory::bytes(host, args[0], &project_base(blend.targets_desc()))
        }
    }
}
