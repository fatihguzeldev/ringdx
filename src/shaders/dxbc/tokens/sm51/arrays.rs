//! Large linked SRV ranges use two ordinary SRVs. The first is
//! an array of (first element, element count), the second is their payload.
//! No generated instructions depend on the number of descriptors.
use super::*;
use crate::shaders::dxbc::BindingModel;

impl Registers {
    pub(crate) fn binding_model(&self) -> BindingModel {
        let mask = self
            .buffers
            .iter()
            .filter(|a| a.payload)
            .fold(0, |mask, a| mask | (1u128 << (a.slot + 1)));
        let textures = self
            .textures
            .iter()
            .fold(0, |mask, a| mask | (1u128 << (a.slot + 1)));
        let samplers = self
            .samplers
            .iter()
            .fold(0, |mask, a| mask | (1u128 << a.sampler));
        if mask == 0 && textures == 0 && samplers == 0 {
            BindingModel::Linked
        } else {
            BindingModel::Indexed {
                buffers: mask,
                textures,
                samplers,
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct BufferArray {
    pub slot: u32,
    pub count: u32,
    pub payload: bool,
    pub residency: bool,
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
            StorageKind::Feedback { .. } => unreachable!("feedback is always writable"),
            StorageKind::Raw => {
                result.extend([0x0300_00a1, 0x0010_7000, self.slot + 1]);
                return;
            }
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
        let token = self.operand[0];
        if !(token & 15 == 6 || query && token & 15 == 10) {
            return Err(ShaderError::unsupported(
                self.at,
                "SM5.1 descriptor selector",
            ));
        }
        let selected = self.index(op, self.temps + 1)?;
        op(
            167,
            &[
                &[WRITE | mask, self.temps],
                &selected,
                &[IMM, 0, 0x0010_7e46, self.slot],
            ],
        );
        Ok(())
    }

    pub(super) fn index(
        &self,
        op: &mut impl FnMut(u32, &[&[u32]]),
        index: u32,
    ) -> Result<[u32; 2], ShaderError> {
        let invalid = || ShaderError::invalid(self.at, "invalid SM5.1 descriptor selector");
        let unsupported = || ShaderError::unsupported(self.at, "SM5.1 descriptor selector");
        let token = self.operand[0];
        let first = extended_end(self.operand, 0).ok_or_else(invalid)?;
        if !matches!(&self.operand[1..first], [] | [1 | 0x20001]) {
            return Err(unsupported());
        }
        let (base, relative) = match ((token >> 25) & 7, &self.operand[first + 1..]) {
            (0, &[fixed]) if fixed >= self.low && fixed - self.low < self.count => (fixed, &[][..]),
            (2, v) => (0, v),
            (3, [base, v @ ..]) => (*base, v),
            _ => return Err(invalid()),
        };

        // The dynamic selector is absolute. A wrapped or too-large index
        // reads (0,0) through the ordinary structured-buffer bounds check.
        let delta = [IMM, base.wrapping_sub(self.low)];
        let selected = if relative.is_empty() {
            delta
        } else {
            op(30, &[&[WRITE | 0x10, index], relative, &delta]);
            [X, index]
        };
        Ok(selected)
    }
}

impl Load<'_> {
    pub(super) fn emit(self, body: &mut Vec<u32>, start: usize) -> Result<(), ShaderError> {
        let at = self.at;
        let invalid = || ShaderError::invalid(at, "invalid SM5.1 indexed buffer read");
        let unsupported = || ShaderError::unsupported(at, "SM5.1 buffer array access");
        let (opcode, shape) = match self.array.kind {
            StorageKind::Feedback { .. } => unreachable!("feedback is always writable"),
            StorageKind::Typed { .. } => (45, 1),
            StorageKind::Raw => (165, 11),
            StorageKind::Structured { stride } => (167, 12 | stride << 5),
        };
        let raw = opcode == 165;
        let prefix = body.split_off(start);
        let header = extended_end(&prefix, 0).ok_or_else(invalid)?;
        let code = prefix[0] & 0x00ff_ffff;
        let query = code == 121;
        let feedback = super::super::feedback_opcode(code);
        if !query && feedback.map_or(code, |(base, _)| base) != opcode {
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
        let value_end = operand_end(&prefix, header).ok_or_else(invalid)?;
        let d = if feedback.is_some() {
            // The ordinary decoder validates the optional status register.
            operand_end(&prefix, value_end).ok_or_else(invalid)?
        } else {
            value_end
        };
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
        match prefix[header..value_end] {
            [0xd000] if feedback.is_some() => {}
            [token, _] if matches!(token & !0xf0, WRITE | 0x0010_2002) && token & 0xf0 != 0 => {}
            _ => return Err(unsupported()),
        }
        let token = self.resource[0];
        let meta = self.temps;
        let index = meta + 1;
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
        .fetch(&mut op, if query { 0x30 } else { 0x70 }, query)?;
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
        // The linker identifies these payload slots to the decoder.
        // Pass (base, count, optional layout, logical index) together
        // so a partial load still checks the original element bounds.
        op(54, &[&[WRITE | 0x10, index], address]);
        op(54, &[&[WRITE | 0x80, meta], &[X, index]]);
        op(
            code | (prefix[0] & 0x8000_0000),
            &[
                &prefix[1..header],
                dst,
                &[XYZW, meta],
                &prefix[addr..],
                &[0x0010_7000 | (token & 0xfff), data],
            ],
        );
        Ok(())
    }
}

#[test]
fn queries_read_packed_counts_while_compact_feedback_retains_the_original_views() {
    use crate::shaders::dxbc::ComputeShader;
    for feedback in [None, Some(226), Some(223)] {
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
        if let Some(code) = feedback {
            if code == 223 {
                // LD_S shares an opcode with texture loads.
                words.splice(2..8, [0x0700_0858, 0x0030_7000, 7, 17, u32::MAX, 0x4444, 5]);
            }
            words.extend([0x0d00_0000 | code, 0x0010_0012, 1, 0x0010_0012, 2, IMM, 0]);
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
        let shader = ComputeShader::parse_with_bindings(&code, regs.binding_model()).unwrap();
        let slot = if feedback.is_some() {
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
fn indexed_buffer_feedback_preserves_status_for_each_layout() {
    use crate::shaders::dxbc::ComputeShader;
    use crate::test_dxbc::ArrayInput::*;
    for input in [Structured, Raw, Uint] {
        for count in [129, u32::MAX] {
            let bytes = crate::test_dxbc::compute_large_srv_array_status(input, count);
            let lookup = |_, _, _| BindingRange::Root {
                visibility: 0,
                table_end: Some(u32::MAX),
            };
            let mut compact = RegisterLink::default();
            let code = compact.shader(&bytes, &lookup);
            let (tokens, registers) = if count == u32::MAX {
                let (_, registers) = code.unwrap();
                assert_eq!(registers.projection(File::Srv, 0), Some(128));
                compact.wider().unwrap().shader(&bytes, &lookup).unwrap()
            } else {
                code.unwrap()
            };
            let array = registers.buffer_array(0).unwrap();
            assert_eq!(array.count, count);
            assert!(array.residency);
            let shader =
                ComputeShader::parse_with_bindings(&tokens, registers.binding_model()).unwrap();
            assert!(shader.source().contains("dx_access_unmapped"));
            assert_eq!(shader.storage_buffers().len(), 3);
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

#[test]
fn indexed_buffer_feedback_keeps_status_when_the_value_is_discarded() {
    use crate::shaders::dxbc::ComputeShader;
    #[rustfmt::skip]
    let mut words = [
        0x0005_0051, 0,
        0x0600_00a1, 0x0030_7000, 7, 17, 145, 5,
        0x0200_005f, 0x0002_0012,
        0x0200_0068, 2,
        0x0400_009b, 1, 1, 1,
        0x0400_0036, 0x0010_0012, 0, 0x0002_000a,
        // ld_raw_s null, r1.x, l(0), t7[r0.x + 17]
        0x0c00_00e2, 0xd000, 0x0010_0012, 1, IMM, 0,
        0x8620_7e46, 0x20001, 7, 17, X, 0,
        0x0100_003e,
    ];
    words[1] = words.len() as u32;
    let base = crate::test_dxbc::compute_fill_shader();
    let bytes = Parts::parse(&base)
        .unwrap()
        .with_specialized_program(&base, &words)
        .unwrap();
    let (code, regs) = RegisterLink::default()
        .shader(&bytes, &|_, _, _| BindingRange::Root {
            visibility: 0,
            table_end: Some(145),
        })
        .unwrap();
    assert!(regs.buffer_array(0).unwrap().residency);
    let shader = ComputeShader::parse_with_bindings(&code, regs.binding_model()).unwrap();
    assert!(shader.source().contains("dx_access_unmapped"));
}

#[test]
fn private_array_temporaries_never_extend_guest_register_access() {
    let lower = |declared: Option<u32>, index| {
        let mut words = vec![0x0001_0051, 0];
        if let Some(count) = declared {
            // The guest temp declaration can precede the SRV declaration.
            words.extend([0x0200_0068, count]);
        }
        #[rustfmt::skip]
        words.extend([
            0x0600_00a1, 0x0030_7000, 7, 17, 145, 5,
            0x0400_0060, 0x0010_1012, 0, 6,
            0x0400_0067, 0x0010_20f2, 0, 1,
            0x0a00_00a5, 0x0010_20f2, 0, IMM, 0, 0x0620_7e46, 7, 17, index, 0,
            0x0100_003e,
        ]);
        words[1] = words.len() as u32;
        lower_linked(
            &words,
            0,
            &mut StageLink {
                shared: &mut RegisterLink::default(),
                lookup: &|_, _, _| BindingRange::Root {
                    visibility: 0,
                    table_end: Some(145),
                },
            },
        )
    };
    let (code, _) = lower(None, 0x0010_100a).unwrap();
    assert!(code.windows(2).any(|w| w == [0x0200_0068, 3]));
    assert!(lower(None, X).is_err());
    assert!(lower(Some(0), 0x0010_100a).is_err());
    let (code, _) = lower(Some(1), X).unwrap();
    assert!(code.windows(2).any(|w| w == [0x0200_0068, 4]));
    assert!(lower(Some(4094), X).is_err());
}

#[test]
fn fixed_srv_indices_pack_only_when_the_register_bank_is_full() {
    use crate::shaders::dxbc::ComputeShader;
    for (count, texture, separate) in [
        (128, false, false),
        (129, false, false),
        (128, true, false),
        (129, true, false),
        (129, true, true),
    ] {
        #[rustfmt::skip]
        let mut words = vec![
            0x0005_0051, 0,
            0x0600_00a1, 0x0030_7000, 7, 17, 145, 5,
            0x0200_0068, 1,
            0x0400_009b, 1, 1, 1,
        ];
        if separate {
            words.splice(
                2..8,
                (17..17 + count).flat_map(|r| [0x0700_1858, 0x0030_7000, r, r, r, 0x5555, 5]),
            );
        } else if texture {
            words.splice(2..8, [0x0700_1858, 0x0030_7000, 7, 17, 145, 0x5555, 5]);
        }
        for register in (17..17 + count).rev() {
            if texture {
                words.extend([0x0b00_002d, WRITE | 0x10, 0, 0x4002, 0, 0, 0, 0]);
            } else {
                words.extend([0x0800_00a5, WRITE | 0x10, 0, IMM, 0]);
            }
            words.extend([0x0020_7e46, if separate { register } else { 7 }, register]);
        }
        words.push(0x0100_003e);
        words[1] = words.len() as u32;
        let base = crate::test_dxbc::compute_fill_shader();
        let bytes = Parts::parse(&base)
            .unwrap()
            .with_specialized_program(&base, &words)
            .unwrap();
        let lookup = |_, _, _| BindingRange::Root {
            visibility: 0,
            table_end: Some(145),
        };
        let mut link = RegisterLink::default();
        let compact = link.shader(&bytes, &lookup);
        let (code, regs) = if count == 128 {
            assert!(link.wider().is_none());
            compact.unwrap()
        } else {
            assert!(compact.is_err());
            link.wider().unwrap().shader(&bytes, &lookup).unwrap()
        };
        let shader = ComputeShader::parse_with_bindings(&code, regs.binding_model()).unwrap();
        assert_eq!(
            shader.storage_buffers().len() + shader.textures().len(),
            if count == 128 { 128 } else { 2 }
        );
    }
}

#[test]
fn all_fixed_srv_reads_reach_the_same_shader() {
    use crate::shaders::dxbc::ComputeShader;

    let lookup = |_, _, _| BindingRange::Root {
        visibility: 0,
        table_end: Some(145),
    };
    let lower = |separate| {
        let bytes = crate::test_dxbc::compute_fixed_srv_sum(separate);
        let mut link = RegisterLink::default();
        assert!(link.shader(&bytes, &lookup).is_err());
        let (code, regs) = link.wider().unwrap().shader(&bytes, &lookup).unwrap();
        assert_eq!(regs.buffer_array(0).unwrap().count, 129);
        assert_eq!(regs.location(File::Srv, 0), (17, 5));
        (code.into_owned(), regs)
    };
    let (code, regs) = lower(false);
    assert_eq!(code, lower(true).0);
    let shader = ComputeShader::parse_with_bindings(&code, regs.binding_model()).unwrap();
    assert_eq!(shader.storage_buffers().len(), 3);
    let module = naga::front::wgsl::parse_str(shader.source()).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&module)
    .unwrap();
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
            let shader =
                ComputeShader::parse_with_bindings(&tokens, registers.binding_model()).unwrap();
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
