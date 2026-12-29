use super::{Error, Kind, Parameter, Region, Result, Signature, block, word};
use crate::{
    graphics::{
        AddressMode, Compare,
        modern::{Filter, SamplerBinding, SamplerDesc, SamplerReduction},
    },
    shaders::dxbc::BindingFile as File,
};
use std::collections::BTreeMap;

pub(crate) fn sampler(raw: &[u8], fixed: bool) -> Result<SamplerBinding> {
    if raw.len() != 52 {
        return Err(Error::INVALID_ARGUMENT);
    }
    let mode = word(raw, 0);
    let filter = mode & !0x180;
    if filter != 0x55 && filter & !0x15 != 0 {
        return Err(Error::INVALID_ARGUMENT);
    }
    let sample = |bit| {
        if filter & bit != 0 {
            Filter::Linear
        } else {
            Filter::Point
        }
    };
    let address = |v| {
        Ok(match v {
            1 => AddressMode::Wrap,
            2 => AddressMode::Mirror,
            3 | 5 => AddressMode::Clamp,
            4 => AddressMode::Border,
            _ => return Err(Error::INVALID_ARGUMENT),
        })
    };
    let axes = [word(raw, 4), word(raw, 8), word(raw, 12)];
    let lod = if fixed { 32 } else { 44 };
    let desc = SamplerDesc {
        min: sample(16),
        mag: sample(4),
        mip: sample(1),
        u: address(axes[0])?,
        v: address(axes[1])?,
        w: address(axes[2])?,
        lod_min: f32::from_bits(word(raw, lod)),
        lod_max: f32::from_bits(word(raw, lod + 4)),
    };
    if !desc.lod_min.is_finite() || !desc.lod_max.is_finite() || desc.lod_min > desc.lod_max {
        return Err(Error::INVALID_ARGUMENT);
    }
    let border = if fixed {
        match word(raw, 28) {
            0 => [0.; 4],
            1 => [0., 0., 0., 1.],
            2 => [1.; 4],
            _ => return Err(Error::UNSUPPORTED),
        }
    } else {
        std::array::from_fn(|i| f32::from_bits(word(raw, 28 + i * 4)))
    };
    let mut state = if filter == 0x55 {
        SamplerBinding::anisotropic(desc, word(raw, 20)).ok_or(Error::INVALID_ARGUMENT)?
    } else {
        SamplerBinding::from(desc)
    };
    state = state
        .with_mirror_once(axes.map(|v| v == 5))
        .with_lod_bias(f32::from_bits(word(raw, 16)))
        .and_then(|s| s.with_border_color(border))
        .ok_or(Error::INVALID_ARGUMENT)?;
    Ok(match mode & 0x180 {
        0x80 => state.with_comparison(Some(match word(raw, 24) {
            1 => Compare::Never,
            2 => Compare::Less,
            3 => Compare::Equal,
            4 => Compare::LessEqual,
            5 => Compare::Greater,
            6 => Compare::NotEqual,
            7 => Compare::GreaterEqual,
            8 => Compare::Always,
            _ => return Err(Error::INVALID_ARGUMENT),
        })),
        0x100 => state.with_reduction(SamplerReduction::Minimum),
        0x180 => state.with_reduction(SamplerReduction::Maximum),
        _ => state,
    })
}

struct Decoder<'a> {
    part: &'a [u8],
    spans: BTreeMap<usize, usize>,
}

impl<'a> Decoder<'a> {
    fn take(&mut self, offset: u32, count: u32, width: usize) -> Result<&'a [u8]> {
        if count == 0 {
            return Ok(&[]);
        }
        let len = (count as usize)
            .checked_mul(width)
            .ok_or(Error::INVALID_ARGUMENT)?;
        let bytes = block(self.part, offset, len)?;
        let start = offset as usize;
        if self
            .spans
            .range(..start + len)
            .next_back()
            .is_some_and(|(_, end)| *end > start)
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.spans.insert(start, start + len);
        Ok(bytes)
    }
}

impl Signature {
    /// Pointer-free binding layout for cached PSOs. The decoded ranges are
    /// already sorted, explicit, and have the defaults of their RTS0 version.
    pub(crate) fn cache_layout(&self, out: &mut Vec<u8>) {
        let mut words = |values: &[u32]| out.extend(values.iter().flat_map(|v| v.to_le_bytes()));
        words(&[
            self.flags,
            self.parameters.len() as u32,
            self.regions.len() as u32,
            self.samplers.len() as u32,
        ]);
        for p in &self.parameters {
            words(&match p.kind {
                Kind::Table(sampler) => [0, sampler as u32],
                Kind::Constants(n) => [1, n],
                Kind::Cbv => [2, 0],
                Kind::Srv => [3, 0],
                Kind::Uav => [4, 0],
            });
        }
        for r in &self.regions {
            words(&[
                r.file as u32,
                r.visibility,
                r.index as u32,
                r.space,
                r.first,
                r.count,
                r.offset,
                r.flags,
            ]);
        }
        for sampler in &self.samplers {
            words(&sampler.key);
        }
    }

    pub(crate) fn decode(part: &[u8]) -> Result<Self> {
        Self::decode_with(&super::StaticSamplers::default(), part)
    }

    pub(super) fn decode_with(pool: &super::StaticSamplers, part: &[u8]) -> Result<Self> {
        let mut decoder = Decoder {
            part,
            spans: BTreeMap::new(),
        };
        let header = decoder.take(0, 1, 24)?;
        let version = word(header, 0);
        let count = word(header, 4);
        let fixed = word(header, 12);
        let flags = word(header, 20);
        if count > 64 || fixed > 2032 {
            return Err(Error::INVALID_ARGUMENT);
        }
        if !matches!(version, 1 | 2) || flags & !0x37f != 0 {
            return Err(Error::UNSUPPORTED);
        }
        let mut parameters = Vec::with_capacity(count as usize);
        let mut regions = Vec::new();
        let mut samplers = Vec::with_capacity(fixed as usize);
        let mut cost = 0;
        let table = decoder.take(word(header, 8), count, 12)?;
        for (index, item) in table.chunks_exact(12).enumerate() {
            let ty = word(item, 0);
            let visibility = word(item, 4);
            if visibility > 7 {
                return Err(Error::UNSUPPORTED);
            }
            let size = if ty == 0 || (ty != 1 && version == 1) {
                8
            } else {
                12
            };
            let data = decoder.take(word(item, 8), 1, size)?;
            let kind = if ty == 0 {
                let n = word(data, 0);
                let stride = if version == 1 { 20 } else { 24 };
                let ranges = decoder.take(word(data, 4), n, stride)?;
                regions
                    .try_reserve(n as usize)
                    .map_err(|_| Error::OUT_OF_MEMORY)?;
                let mut next = Some(0);
                let mut sampler_table = None;
                for range in ranges.chunks_exact(stride) {
                    let file = match word(range, 0) {
                        0 => File::Srv,
                        1 => File::Uav,
                        2 => File::Cbv,
                        3 => File::Sampler,
                        _ => return Err(Error::INVALID_ARGUMENT),
                    };
                    let sampler = file == File::Sampler;
                    if sampler_table.replace(sampler).is_some_and(|s| s != sampler) {
                        return Err(Error::INVALID_ARGUMENT);
                    }
                    let count = word(range, 4);
                    let flags = if version == 2 {
                        word(range, 16)
                    } else if sampler {
                        1
                    } else {
                        3
                    };
                    if flags & !0x1000f != 0
                        || flags & 0x10001 == 0x10001
                        || (flags & 14).count_ones() > 1
                        || flags & 9 == 9
                        || sampler && flags > 1
                    {
                        return Err(Error::INVALID_ARGUMENT);
                    }
                    let offset = match word(range, stride - 4) {
                        u32::MAX => next.ok_or(Error::INVALID_ARGUMENT)?,
                        value => value,
                    };
                    next = if count == u32::MAX {
                        None
                    } else {
                        Some(offset.checked_add(count).ok_or(Error::INVALID_ARGUMENT)?)
                    };
                    regions.push(Region {
                        file,
                        visibility,
                        index,
                        space: word(range, 12),
                        first: word(range, 8),
                        count,
                        offset,
                        flags,
                    });
                }
                Kind::Table(sampler_table.ok_or(Error::INVALID_ARGUMENT)?)
            } else {
                let (kind, file) = match ty {
                    1 => (Kind::Constants(word(data, 8)), File::Cbv),
                    2 => (Kind::Cbv, File::Cbv),
                    3 => (Kind::Srv, File::Srv),
                    4 => (Kind::Uav, File::Uav),
                    _ => return Err(Error::INVALID_ARGUMENT),
                };
                let flags = if ty == 1 {
                    0
                } else if version == 1 {
                    2
                } else {
                    word(data, 8)
                };
                if !matches!(flags, 0 | 2 | 4 | 8) {
                    return Err(Error::INVALID_ARGUMENT);
                }
                regions.push(Region {
                    file,
                    visibility,
                    index,
                    space: word(data, 4),
                    first: word(data, 0),
                    count: 1,
                    offset: 0,
                    flags,
                });
                kind
            };
            let units = match kind {
                Kind::Constants(n) => n,
                Kind::Table(_) => 1,
                _ => 2,
            };
            if units == 0 || units > 64 - cost {
                return Err(Error::INVALID_ARGUMENT);
            }
            cost += units;
            parameters.push(Parameter { kind });
        }
        for (index, s) in decoder
            .take(word(header, 16), fixed, 52)?
            .chunks_exact(52)
            .enumerate()
        {
            let visibility = word(s, 48);
            if visibility > 7 {
                return Err(Error::UNSUPPORTED);
            }
            samplers.push(pool.intern(s)?);
            regions.push(Region {
                file: File::Sampler,
                visibility,
                index: parameters.len() + index,
                space: word(s, 44),
                first: word(s, 40),
                count: 1,
                offset: 0,
                flags: 0,
            });
        }
        regions.sort_unstable_by_key(Region::key);
        for namespace in regions.chunk_by(|a, b| (a.file, a.space) == (b.file, b.space)) {
            let shared = &namespace[..namespace.partition_point(|r| r.visibility == 0)];
            for scope in namespace.chunk_by(|a, b| a.visibility == b.visibility) {
                let mut previous_end = 0;
                let mut globals = shared;
                for region in scope {
                    let start = u64::from(region.first);
                    let end = region.end();
                    if region.count == 0
                        || region.space >= 0xffff_fff0
                        || end > 1u64 << 32
                        || previous_end > start
                    {
                        return Err(Error::INVALID_ARGUMENT);
                    }
                    previous_end = end;
                    // The all-visible prefix is itself sorted and disjoint.
                    // Advance its cursor at most once per range per stage.
                    if region.visibility != 0 {
                        while globals.first().is_some_and(|r| r.end() <= start) {
                            globals = &globals[1..];
                        }
                        if globals.first().is_some_and(|r| u64::from(r.first) < end) {
                            return Err(Error::INVALID_ARGUMENT);
                        }
                    }
                }
            }
        }
        Ok(Self {
            flags,
            parameters,
            regions,
            samplers,
            serialized: Vec::new(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode(words: &[u32]) -> Result<Signature> {
        Signature::decode(
            &words
                .iter()
                .flat_map(|w| w.to_le_bytes())
                .collect::<Vec<_>>(),
        )
    }

    #[test]
    fn mesh_and_amplification_share_register_names_but_have_separate_deny_flags() {
        use super::super::Destination;
        #[rustfmt::skip]
        let mut words=[
            1, 2, 24, 0, 0, 0,
            1, 6, 48, 1, 7, 60,
            5, 2, 4, 5, 2, 4,
        ];
        let root = decode(&words).unwrap();
        for (stage, index, deny) in [
            (Destination::Amplification, 0, 0x100),
            (Destination::Mesh, 1, 0x200),
        ] {
            let input = root.bind(stage, File::Cbv, 1, 16, (5, 2), None).unwrap();
            assert_eq!(root.regions[input.region].index, index);
            assert!(stage.denied(deny));
            assert!(!stage.denied(0x37f ^ deny));
        }
        for visibility in [0, 7] {
            words[7] = visibility;
            assert_eq!(decode(&words), Err(Error::INVALID_ARGUMENT));
        }
    }

    #[test]
    fn tables_preserve_spaces_offsets_and_descriptor_volatility() {
        #[rustfmt::skip]
        let mut words=[
            2,1,24,0,0,0, 0,0,36, 2,44,
            0,5,7,2,0,1, 1,u32::MAX,0,4,3,u32::MAX,
        ];
        let root = decode(&words).unwrap();
        let range = &root.regions[1];
        assert_eq!(
            (range.file, range.offset, range.space, range.flags),
            (File::Uav, 6, 4, 3)
        );
        for (i, val) in [
            (17, 3),
            (15, 9),
            (11, 3),
            (18, 0),
            (13, u32::MAX),
            (12, u32::MAX),
        ] {
            let old = std::mem::replace(&mut words[i], val);
            assert!(decode(&words).is_err(), "{i}");
            words[i] = old;
        }
    }

    #[test]
    fn indexed_ranges_resolve_each_stage_without_hiding_shared_or_overlapping_bindings() {
        use super::super::Stage;
        #[rustfmt::skip]
        let mut words=[
            1,3,24,0,0,0,
            0,1,60, 0,5,68, 0,0,76,
            1,84, 1,104, 1,124,
            0,5,9,2,0,
            0,2,10,2,0,
            0,3,6,2,0,
        ];
        let sig = decode(&words).unwrap();
        let lookup = |stage, reg| sig.region(stage, File::Srv, 2, reg).map(|(_, v)| v.index);
        for stage in [Stage::Compute, Stage::Vertex, Stage::Pixel] {
            assert_eq!(lookup(stage, 5), None);
            assert_eq!(lookup(stage, 8), Some(2));
        }
        assert_eq!(lookup(Stage::Compute, 10), None);
        assert_eq!(lookup(Stage::Vertex, 10), Some(0));
        assert_eq!(lookup(Stage::Pixel, 10), Some(1));
        assert_eq!(lookup(Stage::Pixel, 13), None);
        assert_eq!(lookup(Stage::Vertex, 13), Some(0));
        assert!(sig.region(Stage::Vertex, File::Srv, 3, 8).is_none());
        words[32] = 4;
        assert_eq!(decode(&words), Err(Error::INVALID_ARGUMENT));
        words[32] = 1;
        words[33] = 13;
        assert_eq!(decode(&words), Err(Error::INVALID_ARGUMENT));
        words[33] = 14;
        assert!(decode(&words).is_ok());
    }

    #[test]
    fn static_samplers_share_the_shader_register_namespace() {
        #[rustfmt::skip]
        let mut words=[
            1,1,24,1,64,0, 0,5,36, 1,44,
            3,1,7,2,0,
            0x15,1,2,3,0,1,8,0,0,f32::MAX.to_bits(),7,3,5
        ];
        let sig = decode(&words).unwrap();
        assert_eq!(sig.samplers[0].state.desc().mag, Filter::Linear);
        words[27] = 2;
        assert_eq!(decode(&words), Err(Error::INVALID_ARGUMENT));
        words[28] = 1;
        assert!(decode(&words).is_ok());
        words[28] = 0;
        assert!(decode(&words).is_err());
    }
}
