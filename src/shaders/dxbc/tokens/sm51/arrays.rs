//! Large linked SRV ranges use two ordinary SRVs. The first is
//! an array of (first element, element count), the second is their payload.
//! No generated instructions depend on the number of descriptors.
use super::*;
use crate::shaders::dxbc::BindingModel;

impl Registers {
    pub(crate) fn binding_model(&self) -> BindingModel {
        let mask = self
            .1
            .iter()
            .filter(|a| a.payload && a.kind != StorageKind::Raw)
            .fold(0, |mask, a| mask | (1u128 << (a.slot + 1)));
        if mask == 0 {
            BindingModel::Linked
        } else {
            BindingModel::Indexed(mask)
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct BufferArray {
    pub slot: u32,
    pub count: u32,
    pub payload: bool,
    pub kind: StorageKind,
}

pub(super) fn is_buffer(token: u32) -> bool {
    // DCL_RESOURCE is also used for textures. Only dimension BUFFER (1)
    // can be relocated by adding a base element to its address.
    matches!(token & 0x00ff_ffff, 0x0858 | 161 | 162)
}

impl BufferArray {
    pub(super) fn declare(self, result: &mut Vec<u32>, layout: u32) {
        result.extend([0x0400_00a2, 0x0010_7000, self.slot, 8]);
        let (token, element) = match self.kind {
            StorageKind::Raw => (0x0400_00a2, 4),
            StorageKind::Structured { stride } => (0x0400_00a2, stride),
            StorageKind::Typed { .. } => (0x0400_0858, layout),
        };
        result.extend([token, 0x0010_7000, self.slot + 1, element]);
    }
}

pub(super) struct Load<'a> {
    pub array: BufferArray,
    pub low: u32,
    pub resource: &'a [u32],
    pub temps: u32,
    pub at: usize,
}

const IMM: u32 = 0x4001;
const X: u32 = 0x0010_000a;
const Y: u32 = 0x0010_001a;
const XYZW: u32 = 0x0010_0e46;
const WRITE: u32 = 0x0010_0002;

pub(super) struct Selector<'a> {
    pub operand: &'a [u32],
    pub low: u32,
    pub count: u32,
    pub slot: u32,
    pub temps: u32,
    pub at: usize,
}

impl Selector<'_> {
    pub(super) fn fetch(
        &self,
        op: &mut impl FnMut(u32, &[&[u32]]),
        mask: u32,
        query: bool,
    ) -> Result<(), ShaderError> {
        let invalid = || ShaderError::invalid(self.at, "invalid SM5.1 descriptor selector");
        let unsupported = || ShaderError::unsupported(self.at, "SM5.1 descriptor selector");
        let token = self.operand[0];
        let first = extended_end(self.operand, 0).ok_or_else(invalid)?;
        if !(token & 15 == 6 || query && token & 15 == 10)
            || !matches!(&self.operand[1..first], [] | [1 | 0x20001])
        {
            return Err(unsupported());
        }
        let (base, relative) = match ((token >> 25) & 7, &self.operand[first + 1..]) {
            (0, &[fixed]) if fixed >= self.low && fixed - self.low < self.count => (fixed, &[][..]),
            (2, v) => (0, v),
            (3, [base, v @ ..]) => (*base, v),
            _ => return Err(invalid()),
        };
        let meta = self.temps;
        let index = meta + 1;

        // The dynamic selector is absolute. A wrapped or too-large index
        // reads (0,0) through the ordinary structured-buffer bounds check.
        let delta = [IMM, base.wrapping_sub(self.low)];
        let selected = if relative.is_empty() {
            delta
        } else {
            op(30, &[&[WRITE | 0x10, index], relative, &delta]);
            [X, index]
        };
        op(
            167,
            &[
                &[WRITE | mask, meta],
                &selected,
                &[IMM, 0, 0x0010_7e46, self.slot],
            ],
        );
        Ok(())
    }
}

impl Load<'_> {
    pub(super) fn emit(self, body: &mut Vec<u32>, start: usize) -> Result<(), ShaderError> {
        let at = self.at;
        let invalid = || ShaderError::invalid(at, "invalid SM5.1 indexed buffer read");
        let unsupported = || ShaderError::unsupported(at, "SM5.1 buffer array access");
        let (opcode, shape) = match self.array.kind {
            StorageKind::Typed { .. } => (45, 1),
            StorageKind::Raw => (165, 11),
            StorageKind::Structured { stride } => (167, 12 | stride << 5),
        };
        let raw = opcode == 165;
        let prefix = body.split_off(start);
        let header = extended_end(&prefix, 0).ok_or_else(invalid)?;
        let query = prefix[0] & 0x00ff_ffff == 121;
        if !query && prefix[0] & 0x00ff_ffff != opcode {
            return Err(unsupported());
        }
        for &ext in &prefix[1..header] {
            match ext & 63 {
                2 if (ext & 0x7fff_ffff) >> 6 == shape => {}
                3 if ext & 0x7fc0_0000 == 0
                    && (0..4).all(|i| (1..=8).contains(&((ext >> (6 + i * 4)) & 15))) => {}
                _ => return Err(unsupported()),
            }
        }
        let d = operand_end(&prefix, header).ok_or_else(invalid)?;
        let addr = if query {
            d
        } else {
            operand_end(&prefix, d).ok_or_else(invalid)?
        };
        if query || opcode != 167 {
            if addr != prefix.len() {
                return Err(invalid());
            }
        } else if operand_end(&prefix, addr) != Some(prefix.len()) {
            return Err(invalid());
        }
        let dst = &prefix[header..d];
        if dst.len() != 2 || !matches!(dst[0] & !0xf0, WRITE | 0x0010_2002) || dst[0] & 0xf0 == 0 {
            return Err(unsupported());
        }
        let token = self.resource[0];
        let meta = self.temps;
        let index = meta + 1;
        let valid = meta + 2;
        let mut op = |code: u32, operands: &[&[u32]]| {
            let start = body.len();
            body.push(code);
            for &words in operands {
                body.extend_from_slice(words);
            }
            body[start] |= ((body.len() - start) as u32) << 24;
        };
        Selector {
            operand: self.resource,
            low: self.low,
            count: self.array.count,
            slot: self.array.slot,
            temps: self.temps,
            at,
        }
        .fetch(&mut op, 0x30, query)?;
        if query {
            if raw {
                op(41, &[dst, &[Y, meta, IMM, 2]]);
            } else {
                op(54, &[dst, &[Y, meta]]);
            }
            return Ok(());
        }
        let address = &prefix[d..addr];
        let data = self.array.slot + 1;
        if raw {
            // Raw loads may straddle the end of a view. Check individual
            // words before reading so a neighboring view cannot leak data.
            op(85, &[&[WRITE | 0x10, index], address, &[IMM, 2]]);
            op(30, &[&[WRITE | 0xf0, index, X, index, 0x4002, 0, 1, 2, 3]]);
        } else {
            op(54, &[&[WRITE | 0x10, index], address]);
        }
        let write = WRITE | if raw { 0xf0 } else { 0x10 };
        let read = if raw { XYZW } else { X };
        op(79, &[&[write, valid, read, index, Y, meta]]);
        op(30, &[&[write, index, read, index, X, meta]]);
        // An element at UINT_MAX is always outside a D3D12
        // buffer. Native null descriptors have zero elements.
        op(
            55,
            &[&[write, index, read, valid, read, index, IMM, u32::MAX]],
        );
        if raw {
            for lane in 0..4 {
                if dst[0] & (16 << lane) != 0 {
                    let source = (token >> (4 + lane * 2)) & 3;
                    op(
                        167,
                        &[&[
                            (dst[0] & !0xf0) | (16 << lane),
                            dst[1],
                            X | (source << 4),
                            index,
                            IMM,
                            0,
                            0x0010_7006,
                            data,
                        ]],
                    );
                }
            }
        } else {
            // Retain extensions for the ordinary typed / structured decoder.
            // Narrow formats synthesize alpha=1, and either kind can force
            // a constant via component mapping. Null views always read zero.
            op(
                opcode | (prefix[0] & 0x8000_0000),
                &[
                    &prefix[1..header],
                    &[WRITE | (dst[0] & 0xf0), valid, X, index],
                    &prefix[addr..],
                    &[0x0010_7000 | (token & 0xfff), data],
                ],
            );
            op(55, &[dst, &[Y, meta, XYZW, valid, IMM, 0]]);
        }
        Ok(())
    }
}

#[test]
fn queries_read_packed_counts_while_feedback_retains_the_original_views() {
    use crate::shaders::dxbc::ComputeShader;
    for feedback in [false, true] {
        #[rustfmt::skip]
        let mut words = vec![
            0x0005_0051, 0,
            0x0600_00a1, 0x0030_7000, 7, 17, u32::MAX, 5,
            0x0600_00a1, 0x0030_7000, 8, 0, 999_999, 6,
            0x0200_005f, 0x0002_0012,
            0x0200_0068, 3,
            0x0400_009b, 1, 1, 1,
            0x0400_0036, 0x0010_0012, 0, 0x0002_000a,
        ];
        if feedback {
            words.extend([0x0d00_00e2, 0x0010_0012, 1, 0x0010_0012, 2, IMM, 0]);
        } else {
            words.extend([0x0900_0079, 0x0010_0012, 1]);
        }
        words.extend([0x8620_7e46, 0x20001, 7, 17, X, 0]);
        words.extend([0x0b00_00a5, 0x0010_00f2, 1, IMM, 0]);
        words.extend([0x8620_7e46, 0x20001, 8, 0, X, 0, 0x0100_003e]);
        words[1] = words.len() as u32;
        let base = crate::test_dxbc::compute_fill_shader();
        let shader = Parts::parse(&base)
            .unwrap()
            .with_specialized_program(&base, &words)
            .unwrap();
        let (code, regs) = RegisterLink::default()
            .shader(&shader, &|_, _, _| BindingRange::Root {
                visibility: 0,
                table_end: Some(u32::MAX),
            })
            .unwrap();
        let shader = ComputeShader::parse(&code).unwrap();
        let slot = if feedback {
            assert_eq!(regs.projection(File::Srv, 0), Some(126));
            assert_eq!(shader.storage_buffers().len(), 128);
            126
        } else {
            assert!(!regs.buffer_array(0).unwrap().payload);
            assert_eq!(shader.storage_buffers().len(), 3);
            2
        };
        let array = regs.buffer_array(slot).unwrap();
        assert!(array.payload);
        assert_eq!(array.count, 1_000_000);
    }
}

#[test]
fn shader_size_is_independent_of_array_extent() {
    use crate::shaders::dxbc::ComputeShader;
    use crate::test_dxbc::ArrayInput::*;
    for input in [Structured, Raw, Uint] {
        let mut expected = None;
        for count in [129, 1_000_000, u32::MAX] {
            let bytes = crate::test_dxbc::compute_large_srv_array(input, count);
            let (tokens, registers) = RegisterLink::default()
                .shader(&bytes, &|_, _, _| BindingRange::Root {
                    visibility: 0,
                    table_end: Some(u32::MAX),
                })
                .unwrap();
            assert_eq!(registers.buffer_array(0).unwrap().count, count);
            let shader = ComputeShader::parse(&tokens).unwrap();
            assert_eq!(shader.storage_buffers().len(), 3);
            assert_eq!(
                shader.source(),
                expected.get_or_insert_with(|| shader.source().to_owned())
            );
            let module = naga::front::wgsl::parse_str(shader.source()).unwrap();
            naga::valid::Validator::new(
                naga::valid::ValidationFlags::all(),
                naga::valid::Capabilities::all(),
            )
            .validate(&module)
            .unwrap();
        }
    }
}
