use super::signature::{Signature, declare_register};
use super::{Result, ShaderError, Value, metadata::Metadata};
use crate::shaders::dxbc::{GeometryInput, TessellationDomain, container::Parts};

#[derive(Clone, Copy, Debug)]
pub(super) struct FeedbackMap {
    pub array: bool,
    pub region_used: bool,
}

pub(super) struct Signatures {
    pub width: Option<u32>,
    pub domain: Option<TessellationDomain>,
    pub patch: Signature,
    pub threads: u32,
    pub input: Signature,
    pub output: Signature,
    pub feedback: std::collections::BTreeMap<u32, FeedbackMap>,
    pub texture_arrays: std::collections::BTreeSet<u32>,
    pub typed_buffers: std::collections::BTreeMap<(u32, u32), bool>,
}

fn texture_component(md: &Metadata<'_>, node: u64, at: usize) -> Result<u32> {
    if let [key, kind] = *md.node(node)?
        && md.number(key)? == 0
    {
        match md.number(kind)? {
            4 => return Ok(0x3333), // i32
            5 => return Ok(0x4444), // u32
            9 => return Ok(0x5555), // f32
            _ => {}
        }
    }
    Err(ShaderError::unsupported(at, "DXIL texture component"))
}

fn structure_stride(md: &Metadata<'_>, layout: u64, at: usize) -> Result<u32> {
    if let [tag, stride] = *md.node(layout)?
        && md.number(tag)? == 1
    {
        let stride = md.number(stride)?;
        if (4..=2048).contains(&stride) && stride.is_multiple_of(4) {
            return Ok(stride);
        }
    }
    Err(ShaderError::invalid(
        at,
        "invalid DXIL structured buffer stride",
    ))
}

pub(super) fn declarations(
    words: &mut Vec<u32>,
    parts: &Parts<'_>,
    md: &Metadata<'_>,
    profile: super::Profile,
    at: usize,
) -> Result<Signatures> {
    let super::Profile {
        stage,
        minor: version,
    } = profile;
    let invalid = || ShaderError::invalid(at, "DXIL declaration disagrees with container");
    let [kind, major, minor] = *md.named("dx.shaderModel")? else {
        return Err(invalid());
    };
    let [dx_major, dx_minor] = *md.named("dx.version")? else {
        return Err(invalid());
    };
    if md.text(kind)?
        != match stage {
            0 => "ps",
            1 => "vs",
            2 => "gs",
            4 => "ds",
            _ => "cs",
        }
        || [md.number(major)?, md.number(minor)?] != [6, version]
        || [md.number(dx_major)?, md.number(dx_minor)?] != [1, version]
    {
        return Err(invalid());
    }
    let [entry, _, signature, resources, properties] = *md.named("dx.entryPoints")? else {
        return Err(invalid());
    };
    if !matches!(
        md.value(entry)?,
        Value::Function {
            external: false,
            ..
        }
    ) {
        return Err(invalid());
    }
    let input = parts.input_signature()?;
    let output = parts.output_signature()?;
    let mut domain = None;
    let width = if stage == 4 {
        let [kind, points] = *md.property(properties, 2)? else {
            return Err(invalid());
        };
        let kind = md.number(kind)?;
        let shape = TessellationDomain::decode(kind, at)?;
        let points = md.number(points)?;
        if !(1..=32).contains(&points) {
            return Err(invalid());
        }
        words.extend([
            0x0100_0093 | points << 11,
            0x0100_0095 | kind << 11,
            0x0200_005f,
            0x0001_c002 | (((1 << shape.coordinates()) - 1) << 4),
        ]);
        domain = Some(shape);
        Some(points)
    } else if stage == 2 {
        let [primitive, vertices, streams, topology, instances] = *md.property(properties, 1)?
        else {
            return Err(invalid());
        };
        let primitive = md.number(primitive)?;
        let width = GeometryInput::decode(primitive, 5, at)?.vertices();
        let topology = md.number(topology)?;
        if md.number(streams)? != 1 || !matches!(topology, 1 | 3 | 5) {
            return Err(ShaderError::unsupported(at, "DXIL geometry stream layout"));
        }
        words.extend([
            0x0100_005d | primitive << 11,
            0x0100_005c | topology << 11,
            0x0200_005e,
            md.number(vertices)?,
            0x0200_00ce,
            md.number(instances)?,
        ]);
        Some(width)
    } else {
        None
    };
    let mut threads = 0;
    let (input, output, patch) = if stage == 5 {
        if !input.is_empty() || !output.is_empty() || signature != 0 {
            return Err(invalid());
        }
        words.push(0x0400_009b);
        let [x, y, z] = *md.property(properties, 4)? else {
            return Err(invalid());
        };
        let size = [md.number(x)?, md.number(y)?, md.number(z)?];
        threads = size
            .into_iter()
            .try_fold(1u32, u32::checked_mul)
            .filter(|n| (1..=1024).contains(n))
            .ok_or_else(invalid)?;
        words.extend(size);
        Default::default()
    } else {
        let [ins, outs, patches] = *md.node(signature)? else {
            return Err(invalid());
        };
        let input = Signature::declare(md, ins, &input, at, |slot, mode| {
            let code = if stage == 0 {
                if mode > 7 {
                    return Err(invalid());
                }
                98 | mode << 11
            } else {
                95
            };
            declare_register(
                words,
                slot,
                code,
                if stage == 4 { 25 } else { 1 },
                width,
                None,
                at,
            )
        })?;
        let output = Signature::declare(md, outs, &output, at, |slot, _| {
            declare_register(words, slot, 101, 2, None, None, at)
        })?;
        if domain.is_none() && patches != 0 {
            return Err(invalid());
        }
        let patch = Signature::declare(md, patches, &parts.patch_signature()?, at, |slot, _| {
            declare_register(words, slot, 95, 27, None, domain, at)
        })?;
        (input, output, patch)
    };
    let mut texture_arrays = std::collections::BTreeSet::new();
    let mut feedback = std::collections::BTreeMap::new();
    let mut typed_buffers = std::collections::BTreeMap::new();
    if resources != 0 {
        let classes = md.node(resources)?;
        if classes.len() != 4 {
            return Err(invalid());
        }
        for (class, &list) in classes.iter().enumerate() {
            let ranges = md.node(list)?;
            if ranges.len() > 256 {
                return Err(ShaderError::unsupported(at, "DXIL resource range count"));
            }
            for &item in ranges {
                let [id, _, _, space, first, count, kind, ref extra @ ..] = *md.node(item)? else {
                    return Err(invalid());
                };
                let (kind, first, count) = (md.number(kind)?, md.number(first)?, md.number(count)?);
                let last = if count == u32::MAX {
                    u32::MAX
                } else {
                    first
                        .checked_add(count.checked_sub(1).ok_or_else(invalid)?)
                        .ok_or_else(invalid)?
                };
                let (opcode, reg, param) = match (class, kind, extra) {
                    (0, 7, [samples, component]) if md.number(*samples)? == 0 => {
                        texture_arrays.insert(md.number(id)?);
                        (
                            88 | 8 << 11,
                            0x7000,
                            Some(texture_component(md, *component, at)?),
                        )
                    }
                    (0, 2 | 10, [samples, component]) if md.number(*samples)? == 0 => (
                        88 | (if kind == 10 { 1 } else { 3 }) << 11,
                        0x7000,
                        Some(texture_component(md, *component, at)?),
                    ),
                    (1, 2 | 10, [coherent, counter, rov, component])
                        if [
                            md.number(*coherent)?,
                            md.number(*counter)?,
                            md.number(*rov)?,
                        ] == [0; 3] =>
                    {
                        (
                            156 | (if kind == 10 { 1 } else { 3 }) << 11,
                            0x1e000,
                            Some(texture_component(md, *component, at)?),
                        )
                    }
                    (1, 17 | 18, [coherent, counter, rov, layout])
                        if version >= 5
                            && [
                                md.number(*coherent)?,
                                md.number(*counter)?,
                                md.number(*rov)?,
                            ] == [0; 3] =>
                    {
                        let [tag, mode] = *md.node(*layout)? else {
                            return Err(invalid());
                        };
                        let mode = md.number(mode)?;
                        if md.number(tag)? != 2
                            || mode > 1
                            || feedback
                                .insert(
                                    md.number(id)?,
                                    FeedbackMap {
                                        array: kind == 18,
                                        region_used: mode == 1,
                                    },
                                )
                                .is_some()
                        {
                            return Err(invalid());
                        }
                        (157, 0x1e000, None)
                    }
                    (1, 11, [coherent, counter, rov, _])
                        if [
                            md.number(*coherent)?,
                            md.number(*counter)?,
                            md.number(*rov)?,
                        ] == [0; 3] =>
                    {
                        (157, 0x1e000, None)
                    }
                    (0, 12, [samples, layout]) if md.number(*samples)? == 0 => {
                        (162, 0x7000, Some(structure_stride(md, *layout, at)?))
                    }
                    (1, 12, [coherent, counter, rov, layout])
                        if md.number(*coherent)? == 0
                            && md.number(*rov)? == 0
                            && md.number(*counter)? <= 1 =>
                    {
                        (
                            158 | (md.number(*counter)? << 23),
                            0x1e000,
                            Some(structure_stride(md, *layout, at)?),
                        )
                    }
                    (0, 11, [samples, 0]) if md.number(*samples)? == 0 => (161, 0x7000, None),
                    (2, 1..=65536, _) => (89, 0x8e46, Some(kind.div_ceil(16))),
                    (3, 0, _) => (90, 0x6000, None),
                    _ => return Err(ShaderError::unsupported(at, "DXIL resource kind")),
                };
                let id = md.number(id)?;
                if class < 2 && kind == 10 {
                    typed_buffers.insert((class as u32, id), param == Some(0x5555));
                }
                let length = 6 + u32::from(param.is_some());
                words.extend([opcode | length << 24, reg | 3 << 20, id, first, last]);
                words.extend(param);
                words.push(md.number(space)?);
            }
        }
    }
    Ok(Signatures {
        texture_arrays,
        feedback,
        domain,
        width,
        patch,
        typed_buffers,
        input,
        output,
        threads,
    })
}
