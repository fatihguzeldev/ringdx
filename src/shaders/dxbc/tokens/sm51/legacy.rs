//! SM5.0 has a fixed u-register file in space 0. Keep its native slots in the
//! typed API. For guest PSOs stage visibility can assign two different tables
//! to one native register, requiring remapping the second stage's operands.
use super::*;
use crate::shaders::dxbc::container::Chunk;

pub(super) fn validate_guest(
    chunk: Chunk<'_>,
    mut claim: impl FnMut(u32) -> Result<(), ShaderError>,
) -> Result<(), ShaderError> {
    let fixed_slots = chunk.word(0)? & 0xffff == 0x50;
    let mut pos = 8;
    while pos < chunk.bytes.len() {
        let invalid = || ShaderError::invalid(chunk.offset + pos, "invalid tokenized instruction");
        let header = chunk.word(pos)?;
        let op = header & 2047;
        let length = if op == CUSTOM_DATA {
            chunk.word(pos + 4)?
        } else {
            (header >> 24) & 127
        };
        if length == 0 || length as usize > (chunk.bytes.len() - pos) / 4 {
            return Err(invalid());
        }
        // The DXIL translator emits private instructions for feedback and
        // waves. A raw program never gains that privilege by being linked.
        if op >= 0x700 {
            return Err(ShaderError::invalid(
                chunk.offset + pos,
                "private DXIL instruction",
            ));
        }
        if fixed_slots && matches!(op, 156..=158) {
            if length < 3 || header >> 31 != 0 || chunk.word(pos + 4)? >> 20 != 1 {
                return Err(invalid());
            }
            let slot = chunk.word(pos + 8)?;
            if slot as usize >= UAV_SLOTS {
                return Err(invalid());
            }
            claim(slot)?;
        }
        pos += length as usize * 4;
    }
    Ok(())
}

impl RegisterLink {
    pub(crate) fn reserve_legacy(&mut self, stages: [&[u8]; 5]) -> Result<(), ShaderError> {
        for stage in stages.into_iter().filter(|code| !code.is_empty()) {
            if let Some((chunk, tag)) = Parts::parse(stage)?.program
                && tag != b"DXIL"
                && chunk.word(0)? & 0xffff == 0x50
            {
                validate_guest(chunk, |slot| {
                    self.uav(slot, 0, 0, true, chunk.offset)?;
                    Ok(())
                })?;
            }
        }
        self.fixed_legacy = true;
        Ok(())
    }
}

pub(super) fn remap<'a>(
    chunk: Chunk<'_>,
    parts: &Parts<'_>,
    bytes: &'a [u8],
    link: &mut StageLink<'_>,
) -> Result<(Cow<'a, [u8]>, Registers), ShaderError> {
    let mut slots = [None; UAV_SLOTS];
    let mut changed = false;
    validate_guest(chunk, |slot| {
        let visibility = (link.lookup)(File::Uav, 0, slot).visibility();
        let mapped = link.shared.uav(slot, 0, visibility, true, chunk.offset)?;
        slots[slot as usize] = Some(mapped);
        changed |= mapped != slot;
        Ok(())
    })?;
    let mut registers = Registers::default();
    if !changed {
        return Ok((Cow::Borrowed(bytes), registers));
    }
    let mut words = chunk
        .bytes
        .chunks_exact(4)
        .map(|w| u32::from_le_bytes(w.try_into().unwrap()))
        .collect::<Vec<_>>();
    let mut cursor = 2;
    while cursor < words.len() {
        let invalid =
            || ShaderError::invalid(chunk.offset + cursor * 4, "invalid SM5.0 UAV operand");
        let length = instruction_length(&words, cursor).ok_or_else(invalid)?;
        let packet = &mut words[cursor..cursor + length];
        let op = packet[0] & 2047;
        if matches!(op, 61 | 121 | 156..=158 | 163..=189) {
            let mut pos = extended_end(packet, 0).ok_or_else(invalid)?;
            while pos < length {
                let end = operand_end(packet, pos).ok_or_else(invalid)?;
                if File::operand(packet[pos]) == Some(File::Uav) {
                    if (packet[pos] >> 20) & 31 != 1 {
                        return Err(invalid());
                    }
                    let slot = packet[end - 1];
                    let mapped = slots
                        .get(slot as usize)
                        .copied()
                        .flatten()
                        .ok_or_else(invalid)?;
                    packet[end - 1] = mapped;
                    registers.set(File::Uav, mapped, slot, 0);
                }
                if matches!(op, 156..=158) {
                    break;
                }
                pos = end;
            }
        }
        cursor += length;
    }
    Ok((
        Cow::Owned(parts.with_specialized_program(bytes, &words)?),
        registers,
    ))
}

#[test]
fn legacy_slot_is_fixed_for_typed_draws_and_stage_local_for_guest_roots() {
    let old = crate::test_dxbc::compute_fill_shader();
    let new = crate::test_dxbc::compute_nonuniform_uavs();
    let mut link = RegisterLink::default();
    link.reserve_legacy([&new, &old, &[], &[], &[]]).unwrap();
    let (_, slots) = link.shader(&new, &standalone).unwrap();
    assert_eq!(slots.location(File::Uav, 1), (13, 9));
    assert!(matches!(
        link.shader(&old, &standalone).unwrap().0,
        Cow::Borrowed(_)
    ));
    let mut link = RegisterLink::default();
    link.shader(&old, &standalone).unwrap();
    link.shader(&new, &standalone).unwrap();
    let (rewritten, slots) = link
        .shader(&old, &|_, _, _| BindingRange::Root {
            visibility: 5,
            table_end: None,
        })
        .unwrap();
    let compute = crate::shaders::dxbc::ComputeShader::parse(&rewritten).unwrap();
    assert_eq!(compute.storage_buffers()[0].slot, 3);
    assert_eq!(slots.location(File::Uav, 3), (0, 0));
}
