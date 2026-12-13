//! Fetch each wide sampler from one compact row independently of its texture index.
use super::*;

pub(super) fn supports(opcode: u32) -> bool {
    matches!(opcode, 69..=74 | 108 | 109 | 126..=128)
}

#[derive(Clone, Copy)]
pub(super) struct SamplerArray {
    pub sampler: u32,
    pub srv: u32,
    pub count: u32,
}

impl Registers {
    pub(crate) fn sampler_array(&self, slot: u32) -> Option<(u32, u32)> {
        self.samplers
            .iter()
            .find(|a| a.sampler == slot)
            .map(|a| (a.srv, a.count))
    }

    pub(crate) fn sampler_metadata(&self, slot: u32) -> bool {
        self.samplers.iter().any(|a| a.srv == slot)
    }
}

impl SamplerArray {
    pub(super) fn declare(self, result: &mut Vec<u32>, sampler: &Range<'_>) {
        result.extend([0x0400_00a2, 0x0010_7000, self.srv, 36]);
        sampler.emit(self.sampler, result);
    }

    pub(super) fn prepare(
        self,
        body: &mut Vec<u32>,
        start: usize,
        selector: arrays::Selector<'_>,
    ) -> Result<usize, ShaderError> {
        let prefix = body.split_off(start);
        let opcode = textures::operation(prefix[0] & 2047);
        let swizzle = selector.operand[0] & 0xfff;
        // Gather uses the sampler operand to select the source channel.
        if !supports(opcode) || !(matches!(swizzle, 0 | 0xe46) || matches!(opcode, 109 | 126..=128))
        {
            return Err(ShaderError::invalid(
                selector.at,
                "invalid SM5.1 indexed sampler",
            ));
        }
        let temp = selector.temps;
        let mut op = |code: u32, operands: &[&[u32]]| {
            let begin = body.len();
            body.push(code);
            for words in operands {
                body.extend_from_slice(words);
            }
            body[begin] |= ((body.len() - begin) as u32) << 24;
        };
        // Preserve the selector until the final scalar load replaces it.
        let selected = selector.index(&mut op, temp + 2)?;
        for (offset, mask) in [(0, 0xf0), (1, 0xf0), (2, 0x10)] {
            op(
                167,
                &[
                    &[0x0010_0002 | mask, temp + offset],
                    &selected,
                    &[0x4001, 16 * offset, 0x0010_7e46, self.srv],
                ],
            );
        }
        let start = body.len();
        body.extend(prefix);
        body.extend([0x0010_6000 | swizzle, self.sampler]);
        Ok(start)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shaders::dxbc::{ComputeShader, enable_extended_sampler_source};

    #[test]
    fn indexed_sampler_state_is_constant_size_even_for_unbounded_ranges() {
        let mut lengths = Vec::new();
        for count in [17, 2048, u32::MAX] {
            let (tokens, slots) = RegisterLink::default()
                .shader(
                    include_bytes!("../../../../../tests/support/dxil/sampled_textures.cs.dxil"),
                    &|file, _, first| BindingRange::Root {
                        visibility: 0,
                        table_end: Some(if file == File::Sampler {
                            first.saturating_add(count - 1)
                        } else {
                            1_000_016
                        }),
                    },
                )
                .unwrap();
            let shader =
                ComputeShader::parse_with_bindings(&tokens, slots.binding_model()).unwrap();
            assert_eq!(shader.samplers().len(), 1);
            let sampler = shader.samplers()[0];
            assert!(sampler.indexed && sampler.manual && !sampler.native);
            assert_eq!(slots.location(File::Sampler, sampler.slot), (3, 6));
            let (srv, extent) = slots.sampler_array(sampler.slot).unwrap();
            assert_eq!(extent, count);
            assert!(slots.sampler_metadata(srv));
            assert_eq!(shader.sample_pairs().len(), 1);
            let source = enable_extended_sampler_source(Cow::Borrowed(shader.source()));
            lengths.push((tokens.len(), source.len()));
            let module = naga::front::wgsl::parse_str(&source)
                .unwrap_or_else(|e| panic!("{}", e.emit_to_string(&source)));
            naga::valid::Validator::new(
                naga::valid::ValidationFlags::all(),
                naga::valid::Capabilities::all(),
            )
            .validate(&module)
            .unwrap();
        }
        assert!(lengths.iter().all(|len| *len == lengths[0]));
    }

    #[test]
    fn open_texture_and_sampler_ranges_only_pack_on_demand() {
        let code = include_bytes!("../../../../../tests/support/dxil/sampled_textures.cs.dxil");
        let open = |_, _, _| BindingRange::Root {
            visibility: 0,
            table_end: Some(u32::MAX),
        };
        let mut link = RegisterLink::default();
        let (compact_tokens, compact) = link.shader(code, &open).unwrap();
        assert!(link.wider().unwrap().index_open_samplers);
        assert_eq!(compact.projection(File::Srv, 0), Some(128));
        assert_eq!(compact.projection(File::Sampler, 0), Some(16));
        ComputeShader::parse_with_bindings(&compact_tokens, compact.binding_model()).unwrap();
        let mut link = RegisterLink::layered();
        let (tokens, packed) = link.shader(code, &open).unwrap();
        assert!(link.wider().is_none());
        let shader = ComputeShader::parse_with_bindings(&tokens, packed.binding_model()).unwrap();
        assert_eq!(shader.textures().len(), 1);
        assert_eq!(shader.samplers().len(), 1);
        assert_eq!(packed.sampler_array(0).unwrap().1, u32::MAX);
        assert_eq!(
            packed.texture_array(shader.textures()[0].slot).unwrap().1,
            u32::MAX
        );
    }

    #[test]
    fn finite_wide_samplers_keep_open_textures_individually_addressable() {
        let code = include_bytes!("../../../../../tests/support/dxil/sampled_textures.cs.dxil");
        let lookup = |file, _, first: u32| BindingRange::Root {
            visibility: 0,
            table_end: Some(if file == File::Sampler {
                first + 2047
            } else {
                u32::MAX
            }),
        };
        let mut link = RegisterLink::default();
        let (tokens, compact) = link.shader(code, &lookup).unwrap();
        let shader = ComputeShader::parse_with_bindings(&tokens, compact.binding_model()).unwrap();
        assert!(link.wider().unwrap().pack_srvs);
        assert_eq!(shader.textures().len(), 127);
        assert_eq!(shader.samplers().len(), 1);
        assert_eq!(compact.sampler_array(0).unwrap().1, 2048);
        assert_eq!(shader.sample_pairs().len(), 127);
    }
}
