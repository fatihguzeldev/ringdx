//! Large linked SRV ranges use two ordinary structured SRVs. The first is
//! an array of (first element, element count), the second is their payload.
//! No generated instructions depend on the number of descriptors.
use super::*;

#[derive(Clone, Copy, Debug)]
pub(crate) struct BufferArray {
    pub slot: u32,
    pub count: u32,
    /// Zero for a ByteAddressBuffer, otherwise the source structure stride.
    pub stride: u32,
}

impl BufferArray {
    pub(crate) fn element_bytes(self) -> u32 {
        self.stride.max(4)
    }

    pub(super) fn declare(self, result: &mut Vec<u32>) {
        for (slot, stride) in [(self.slot, 8), (self.slot + 1, self.element_bytes())] {
            result.extend([0x0400_00a2, 0x0010_7000, slot, stride]);
        }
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

impl Load<'_> {
    pub(super) fn emit(self, body: &mut Vec<u32>, start: usize) -> Result<(), ShaderError> {
        let at = self.at;
        let invalid = || ShaderError::invalid(at, "invalid SM5.1 indexed buffer read");
        let unsupported = || ShaderError::unsupported(at, "SM5.1 buffer array access");
        let raw = self.array.stride == 0;
        let prefix = body.split_off(start);
        let header = extended_end(&prefix, 0).ok_or_else(invalid)?;
        if prefix[0] & 0x00ff_ffff != if raw { 165 } else { 167 } {
            return Err(unsupported());
        }
        for &ext in &prefix[1..header] {
            match ext & 63 {
                2 if (ext & 0x7fff_ffff) >> 6
                    == if raw { 11 } else { 12 | self.array.stride << 5 } => {}
                3 if ext & 0x7fc0_0000 == 0
                    && (0..4).all(|i| (1..=8).contains(&((ext >> (6 + i * 4)) & 15))) => {}
                _ => return Err(unsupported()),
            }
        }
        let d = operand_end(&prefix, header).ok_or_else(invalid)?;
        let addr = operand_end(&prefix, d).ok_or_else(invalid)?;
        if (raw && addr != prefix.len())
            || (!raw && operand_end(&prefix, addr) != Some(prefix.len()))
        {
            return Err(invalid());
        }
        let dst = &prefix[header..d];
        if dst.len() != 2 || !matches!(dst[0] & !0xf0, WRITE | 0x0010_2002) || dst[0] & 0xf0 == 0 {
            return Err(unsupported());
        }
        let token = self.resource[0];
        let first = extended_end(self.resource, 0).ok_or_else(invalid)?;
        if token & 15 != 6 || !matches!(&self.resource[1..first], [] | [1 | 0x20001]) {
            return Err(unsupported());
        }
        let (base, relative) = match ((token >> 25) & 7, &self.resource[first + 1..]) {
            (0, &[fixed]) if fixed >= self.low && fixed - self.low < self.array.count => {
                (fixed, &[][..])
            }
            (2, v) => (0, v),
            (3, [base, v @ ..]) => (*base, v),
            _ => return Err(invalid()),
        };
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
                &[WRITE | 0x30, meta],
                &selected,
                &[IMM, 0, 0x0010_7e46, self.array.slot],
            ],
        );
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
        // A structured element at UINT_MAX is always outside a D3D12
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
            op(
                167,
                &[
                    dst,
                    &[X, index],
                    &prefix[addr..],
                    &[0x0010_7000 | (token & 0xfff), data],
                ],
            );
        }
        Ok(())
    }
}

#[test]
fn projected_queries_and_feedback_leave_two_slots_for_a_large_table() {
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
        assert_eq!(regs.projection(File::Srv, 0), Some(126));
        assert_eq!(regs.buffer_array(126).unwrap().count, 1_000_000);
        assert_eq!(
            ComputeShader::parse(&code).unwrap().storage_buffers().len(),
            128
        );
    }
}

#[test]
fn shader_size_is_independent_of_array_extent() {
    use crate::shaders::dxbc::ComputeShader;
    for raw in [false, true] {
        let mut expected = None;
        for count in [129, 1_000_000, u32::MAX] {
            let bytes = crate::test_dxbc::compute_large_srv_array(raw, count);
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
