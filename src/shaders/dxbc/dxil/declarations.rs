use super::signature::{Signature, declare_register};
use super::{Result, ShaderError, Value, metadata::Metadata};
use crate::shaders::dxbc::{
    GeometryInput, SystemValue, TessellationDomain, TextureDimension, container::Parts,
};

#[derive(Clone, Copy, Debug)]
pub(super) struct FeedbackMap {
    pub array: bool,
    pub region_used: bool,
}

pub(super) struct Hull {
    pub entry: u32,
    pub patch_entry: u32,
    pub control: Vec<u32>,
    pub patch: Vec<u32>,
}

#[derive(Default)]
pub(super) struct Signatures {
    pub library: std::collections::BTreeMap<usize, (u32, u32, u32)>,
    pub mesh_resources: Vec<super::MeshResource>,
    pub mesh: Option<super::lower::mesh::Outputs>,
    pub payload_bytes: u32,
    pub amplification: Option<super::lower::mesh::Fanout>,
    pub hull: Option<Hull>,
    pub stage: u32,
    pub sample_index: Option<(usize, u32)>,
    pub width: Option<u32>,
    pub output_points: Option<u32>,
    pub domain: Option<TessellationDomain>,
    pub patch: Signature,
    pub threads: u32,
    pub workgroup: [u32; 3],
    pub input: Signature,
    pub output: Signature,
    pub feedback: std::collections::BTreeMap<u32, FeedbackMap>,
    pub textures: std::collections::BTreeMap<(u32, u32), TextureDimension>,
    pub typed_buffers: std::collections::BTreeMap<(u32, u32), bool>,
}

// Coherence and ordering belong to the declaration, not to the handle.
// Pass both through the common UAV linker for every storage shape.
pub(super) fn uav(
    md: &Metadata<'_>,
    kind: u32,
    extra: &[u64],
    pixel: bool,
    at: usize,
) -> Result<(u32, u64)> {
    let [coherent, counter, ordered, layout] = *extra else {
        return Err(ShaderError::invalid(at, "DXIL UAV declaration"));
    };
    let coherent = md.number(coherent)?;
    let counter = md.number(counter)?;
    let ordered = md.number(ordered)?;
    if coherent > 1 || counter > u32::from(kind == 12) || ordered > u32::from(pixel) {
        return Err(ShaderError::unsupported(at, "DXIL UAV flags"));
    }
    Ok((coherent << 16 | ordered << 17 | counter << 23, layout))
}

impl Signatures {
    // DXIL resource kinds and DXBC dimension tokens use different numbering.
    // Preserve the declared shape by class and ID before relocating registers.
    pub(super) fn declare_view(
        &mut self,
        md: &Metadata<'_>,
        key: (u32, u32),
        kind: u32,
        extra: &[u64],
        at: usize,
    ) -> Result<(u32, u32)> {
        use TextureDimension::*;
        let class = key.0;
        let (samples, flags, layout) = match (class, extra) {
            (0, [samples, layout]) => (md.number(*samples)?, 0, *layout),
            (1, _) => {
                let (flags, layout) = uav(md, kind, extra, self.stage == 0, at)?;
                (0, flags, layout)
            }
            _ => return Err(ShaderError::unsupported(at, "DXIL view flags")),
        };
        if samples > 127 || samples != 0 && !matches!(kind, 3 | 8) {
            return Err(ShaderError::invalid(at, "DXIL sample count"));
        }
        let component = texture_component(md, layout, at)?;
        if self.typed_buffers.contains_key(&key) || self.textures.contains_key(&key) {
            return Err(ShaderError::invalid(at, "duplicate DXIL view"));
        }
        let (dimension, token) = match kind {
            1 => (D1, 2),
            2 => (D2, 3),
            3 if class == 0 => (D2Ms, 4),
            4 => (D3, 5),
            5 if class == 0 => (Cube, 6),
            6 => (D1Array, 7),
            7 => (D2Array, 8),
            8 if class == 0 => (D2MsArray, 9),
            9 if class == 0 => (CubeArray, 10),
            10 => {
                self.typed_buffers.insert(key, component == 0x5555);
                return Ok((1 << 11 | flags, component));
            }
            _ => return Err(ShaderError::unsupported(at, "DXIL view dimension")),
        };
        self.textures.insert(key, dimension);
        Ok((token << 11 | samples << 16 | flags, component))
    }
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

pub(super) fn structure_stride(md: &Metadata<'_>, layout: u64, at: usize) -> Result<u32> {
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
    library: Option<(&super::library::Entry, &std::collections::BTreeSet<usize>)>,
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
            _ if library.is_some() => "lib",
            0 => "ps",
            1 => "vs",
            2 => "gs",
            3 => "hs",
            4 => "ds",
            _ => "cs",
        }
        || [md.number(major)?, md.number(minor)?] != [6, version]
        || [md.number(dx_major)?, md.number(dx_minor)?] != [1, version]
    {
        return Err(invalid());
    }
    let [entry, _, signature, resources, properties] = if let Some((entry, _)) = library {
        entry.metadata
    } else {
        md.named("dx.entryPoints")?
            .try_into()
            .map_err(|_| invalid())?
    };
    let Value::Function {
        body: Some(entry), ..
    } = md.value(entry)?
    else {
        return Err(invalid());
    };
    const EARLY_DEPTH_STENCIL: u64 = 1 << 3;
    if stage == 0 && md.shader_flags(properties)? & EARLY_DEPTH_STENCIL != 0 {
        words.push(0x0100_206a);
    }
    let input = parts.input_signature()?;
    let output = parts.output_signature()?;
    let mut domain = None;
    let mut hull = None;
    let mut output_points = None;
    let width = if stage == 3 {
        let [patch, ins, outs, shape, partition, output, maximum] = *md.property(properties, 3)?
        else {
            return Err(invalid());
        };
        let Value::Function {
            body: Some(patch), ..
        } = md.value(patch)?
        else {
            return Err(invalid());
        };
        let Value::Constant(maximum, true) = md.value(maximum)? else {
            return Err(invalid());
        };
        let (ins, outs, shape) = (md.number(ins)?, md.number(outs)?, md.number(shape)?);
        let (partition, output) = (md.number(partition)?, md.number(output)?);
        if patch == entry
            || !(1..=32).contains(&ins)
            || !(1..=32).contains(&outs)
            || !(1..=4).contains(&partition)
            || !(1..=4).contains(&output)
        {
            return Err(invalid());
        }
        domain = Some(TessellationDomain::decode(shape, at)?);
        words.extend([
            0x0100_0071,
            0x0100_0093 | ins << 11,
            0x0100_0094 | outs << 11,
            0x0100_0095 | shape << 11,
            0x0100_0096 | partition << 11,
            0x0100_0097 | output << 11,
            0x0200_0098,
            maximum,
        ]);
        output_points = Some(outs);
        hull = Some(Hull {
            entry,
            patch_entry: patch,
            control: vec![0x0100_0072, 0x0200_005f, 0x0001_6000],
            patch: vec![0x0100_0073],
        });
        Some(ins)
    } else if stage == 4 {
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
    let mut workgroup = [0; 3];
    let mut sample_index = None;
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
        workgroup = size;
        Default::default()
    } else {
        let [ins, outs, patches] = *md.node(signature)? else {
            return Err(invalid());
        };
        if let Some(h) = &mut hull {
            for slot in &input {
                declare_register(&mut h.patch, slot, 95, 25, width, None, at)?;
            }
            for slot in &output {
                declare_register(&mut h.patch, slot, 95, 26, output_points, None, at)?;
            }
        }
        let io = hull.as_mut().map_or(&mut *words, |h| &mut h.control);
        let input = Signature::declare(md, ins, &input, at, |slot, mode| {
            if stage == 2 && slot.location == u32::MAX {
                return Ok(());
            }
            if stage == 0 && slot.system_value == SystemValue::SampleIndex {
                if mode != 1 || slot.location != u32::MAX {
                    return Err(invalid());
                }
                let row = input.iter().position(|i| i == slot).ok_or_else(invalid)?;
                let location = (0..32)
                    .find(|&reg| input.iter().all(|i| i.location != reg))
                    .ok_or_else(|| {
                        ShaderError::unsupported(at, "DXIL sample input register limit")
                    })?;
                sample_index = Some((row, location));
                let mut assigned = slot.clone();
                assigned.location = location;
                return declare_register(io, &assigned, 98 | mode << 11, 1, None, None, at);
            }
            let code = if stage == 0 {
                if mode > 7 {
                    return Err(invalid());
                }
                98 | mode << 11
            } else {
                95
            };
            declare_register(
                io,
                slot,
                code,
                if stage == 4 { 25 } else { 1 },
                width,
                None,
                at,
            )
        })?;
        let output = Signature::declare(md, outs, &output, at, |slot, mode| {
            if let Some(token) = super::signature::scalar_output(slot.system_value) {
                if stage != 0 || mode != 0 || slot.semantic_index != 0 || slot.mask != 1 {
                    return Err(invalid());
                }
                io.extend([0x0200_0065, token]);
                return Ok(());
            }
            declare_register(io, slot, 101, 2, None, None, at)
        })?;
        if domain.is_none() && patches != 0 {
            return Err(invalid());
        }
        let patch = Signature::declare(md, patches, &parts.patch_signature()?, at, |slot, _| {
            if let Some(h) = &mut hull {
                declare_register(&mut h.patch, slot, 101, 2, None, domain, at)
            } else {
                declare_register(words, slot, 95, 27, None, domain, at)
            }
        })?;
        (input, output, patch)
    };
    let mut views = Signatures {
        stage,
        ..Default::default()
    };
    let mut feedback = std::collections::BTreeMap::new();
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
                let [id, global, _, space, first, count, kind, ref extra @ ..] = *md.node(item)?
                else {
                    return Err(invalid());
                };
                let (kind, first, count) = (md.number(kind)?, md.number(first)?, md.number(count)?);
                if let Some((_, used)) = library {
                    let Value::LibraryGlobal {
                        id: slot,
                        count: length,
                        ..
                    } = md.value(global)?
                    else {
                        return Err(invalid());
                    };
                    if !used.contains(&slot) {
                        continue;
                    }
                    if length.unwrap_or(1) != count {
                        return Err(invalid());
                    }
                    if first == u32::MAX || matches!(kind, 17 | 18) && class == 1 {
                        return Err(ShaderError::unsupported(
                            at,
                            "DXIL library resource binding",
                        ));
                    }
                    if views
                        .library
                        .insert(slot, (class as u32, md.number(id)?, first))
                        .is_some()
                    {
                        return Err(invalid());
                    }
                }
                let last = if count == u32::MAX {
                    u32::MAX
                } else {
                    first
                        .checked_add(count.checked_sub(1).ok_or_else(invalid)?)
                        .ok_or_else(invalid)?
                };
                let (opcode, reg, param) = match (class, kind, extra) {
                    (0 | 1, 1..=10, _) => {
                        let (controls, component) = views.declare_view(
                            md,
                            (class as u32, md.number(id)?),
                            kind,
                            extra,
                            at,
                        )?;
                        let (op, file) = if class == 0 {
                            (88, 0x7000)
                        } else {
                            (156, 0x1e000)
                        };
                        (op | controls, file, Some(component))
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
                    (1, 11 | 12, _) => {
                        let (flags, layout) = uav(md, kind, extra, stage == 0, at)?;
                        if kind == 11 && layout == 0 {
                            (157 | flags, 0x1e000, None)
                        } else if kind == 12 {
                            (
                                158 | flags,
                                0x1e000,
                                Some(structure_stride(md, layout, at)?),
                            )
                        } else {
                            return Err(invalid());
                        }
                    }
                    (0, 12, [samples, layout]) if md.number(*samples)? == 0 => {
                        (162, 0x7000, Some(structure_stride(md, *layout, at)?))
                    }
                    (0, 11, [samples, 0]) if md.number(*samples)? == 0 => (161, 0x7000, None),
                    (2, 1..=65536, _) => (89 | 0x800, 0x8e46, Some(kind.div_ceil(16))),
                    (3, 0 | 1, [0]) => (90 | kind << 11, 0x6000, None),
                    _ => return Err(ShaderError::unsupported(at, "DXIL resource kind")),
                };
                let id = md.number(id)?;
                let length = 6 + u32::from(param.is_some());
                words.extend([opcode | length << 24, reg | 3 << 20, id, first, last]);
                words.extend(param);
                words.push(md.number(space)?);
            }
        }
    }
    if library.is_some_and(|(_, used)| used.len() != views.library.len()) {
        return Err(invalid());
    }
    Ok(Signatures {
        sample_index,
        output_points,
        hull,
        feedback,
        domain,
        width,
        patch,
        input,
        output,
        threads,
        workgroup,
        ..views
    })
}
