//! lib_6_x carries signatures per entry and resource definitions on the null
//! entry. Resolve the LLVM body independently of metadata ordering, then hand
//! the existing pipeline linker one self-contained SM5.1 stage per export.
use super::{
    Export, Profile, Result, ShaderError, Value, bitcode::Record, lower, metadata::Metadata,
    values::Values,
};
use crate::shaders::dxbc::{MAX_CONTAINER_BYTES, container::Parts};
use std::collections::BTreeSet;

pub(super) struct Entry {
    pub metadata: [u64; 5],
    pub body: u32,
    pub count: u32,
}

fn invalid(at: usize) -> ShaderError {
    ShaderError::invalid(at, "invalid DXIL library entry")
}

pub(super) fn exports(
    records: &[Record],
    minor: u32,
    requested: &BTreeSet<&str>,
    source: &[u8],
    at: usize,
) -> Result<Vec<Export>> {
    let root = crate::shaders::dxbc::root_signature(source)?;
    let count = records
        .iter()
        .filter_map(|r| r.function)
        .max()
        .ok_or_else(|| invalid(at))?
        + 1;
    // Read module declarations only. Metadata cannot refer to a local SSA ID.
    let module = Values::library(records, at, u32::MAX, count)?;
    let md = Metadata::new(records, &module.values, at)?;
    let node = |id: u64| md.node(id.checked_add(1).ok_or_else(|| invalid(at))?);
    let [global, entries @ ..] = md.entries()? else {
        return Err(invalid(at));
    };
    let [0, empty, 0, resources, flags] = *node(*global)? else {
        return Err(invalid(at));
    };
    // Global flags summarize the library, not the active shader stage.
    md.shader_flags(flags)?;
    if !md.text(empty)?.is_empty() || entries.is_empty() || entries.len() > 4096 {
        return Err(invalid(at));
    }
    let mut names = BTreeSet::new();
    let mut exports = vec![];
    let mut budget = MAX_CONTAINER_BYTES;
    let mut work = 8 * 1024 * 1024usize;
    let scan = records.iter().map(|r| 1 + r.args.len()).sum::<usize>();
    for &id in entries {
        let [function, key, signature, 0, props] = *node(id)? else {
            return Err(invalid(at));
        };
        let name = md.text(key)?;
        let Value::Function {
            id,
            body: Some(body),
            ..
        } = md.value(function)?
        else {
            return Err(invalid(at));
        };
        if name.is_empty()
            || name.len() > 4096
            || name.contains('\0')
            || !names.insert(name.clone())
            || module.names.get(&id) != Some(&name)
        {
            return Err(invalid(at));
        }
        if !requested.is_empty() && !requested.contains(name.as_str()) && !requested.contains("*") {
            continue;
        }
        let stage = md.number(md.property_id(props, 8)?.ok_or_else(|| invalid(at))?)?;
        if stage > 5 && !(matches!(stage, 13 | 14) && minor == 5) {
            return Err(ShaderError::unsupported(at, "DXIL library stage"));
        }
        // Bound repeated declaration scans and expanded code separately.
        work = work
            .checked_sub(scan)
            .ok_or_else(|| ShaderError::unsupported(at, "DXIL library work limit"))?;
        let [inputs, outputs, patch] = match *md.node(signature)? {
            [] if matches!(stage, 5 | 14) && signature == 0 => [0; 3],
            [inputs, outputs, patch] if !matches!(stage, 5 | 14) => [inputs, outputs, patch],
            _ => return Err(invalid(at)),
        };
        let template = container(
            &signature_rows(&md, inputs, false, at)?,
            &signature_rows(&md, outputs, false, at)?,
            &signature_rows(&md, patch, stage == 13, at)?,
            stage == 13,
            root,
        );
        let parts = Parts::parse(&template)?;
        let entry = Entry {
            metadata: [function, key, signature, resources, props],
            body,
            count,
        };
        let mesh = match stage {
            13 => Some(MeshBody::Mesh(Box::new(super::MeshShader::lower_entry(
                &parts,
                records,
                at,
                Some(&entry),
            )?))),
            14 => Some(MeshBody::Amplification(super::Amplification::lower_entry(
                &parts,
                records,
                at,
                None,
                Some(&entry),
            )?)),
            _ => None,
        };
        let code = if mesh.is_some() {
            // Keep the original library in the persistent key. Its selected
            // entry name distinguishes programs sharing these bytes.
            source.to_vec()
        } else {
            let program =
                lower::stage(&parts, Profile { stage, minor }, records, Some(&entry), at)?;
            parts.with_program_and_sample(&template, &program.words, program.sample_index)?
        };
        budget = budget
            .checked_sub(code.len())
            .ok_or_else(|| ShaderError::unsupported(at, "DXIL library expansion limit"))?;
        exports.push(Export {
            name,
            stage,
            inputs: parts.input_signature()?,
            outputs: parts.output_signature()?,
            code,
            mesh,
        });
    }
    Ok(exports)
}

// The DXIL SemanticKind and ComponentType numbers differ from the D3D
// signature enums. Flatten each row, retaining packed column masks.
fn signature_rows(md: &Metadata<'_>, list: u64, primitive: bool, at: usize) -> Result<Vec<u8>> {
    let mut rows = vec![];
    let mut strings = vec![];
    for &id in md.node(list)? {
        let [_, name, ty, semantic, indices, _, n, cols, first, col, ..] = *md.node(id)? else {
            return Err(invalid(at));
        };
        let name = md.text(name)?;
        let indices = md.node(indices)?;
        if name.len() > 1024
            || name.contains('\0')
            || indices.is_empty()
            || indices.len() != md.number(n)? as usize
            || rows.len() + indices.len() > 128
        {
            return Err(invalid(at));
        }
        let semantic = md.number(semantic)?;
        let ty = match md.number(ty)? {
            1 if primitive && semantic == 30 => 1,
            4 => 2,
            5 => 1,
            9 => 3,
            _ => return Err(ShaderError::unsupported(at, "DXIL library component type")),
        };
        let system = match semantic {
            30 if primitive => 25,
            0 => 0,
            1 => 6,
            2 => 8,
            3 => 1,
            4 => 4,
            5 => 5,
            6 => 2,
            7 => 3,
            10 => 7,
            13 => 9,
            14 => 66,
            15 => 70,
            16 => 64,
            17 => 65,
            18 => 68,
            19 => 67,
            20 => 69,
            // DXBC distinguishes triangle, quad and isoline factors. The
            // domain and partitioning are declared on the hull/domain stage.
            25 => match indices.len() {
                4 => 11,
                3 => 13,
                2 => 15,
                _ => return Err(invalid(at)),
            },
            26 => match indices.len() {
                2 => 12,
                1 => 14,
                _ => return Err(invalid(at)),
            },
            _ => return Err(ShaderError::unsupported(at, "DXIL library semantic")),
        };
        let (first, cols, col) = (md.number(first)?, md.number(cols)?, md.number(col)?);
        let col = if first == u32::MAX && col == 255 && cols == 1 {
            0
        } else {
            col
        };
        if !(1..=4).contains(&cols) || col > 4 - cols {
            return Err(invalid(at));
        }
        let mask = ((1u32 << cols) - 1) << col;
        for (row, &idx) in indices.iter().enumerate() {
            let register = first.checked_add(row as u32).ok_or_else(|| invalid(at))?;
            rows.push([
                strings.len() as u32,
                md.number(idx)?,
                system,
                ty,
                register,
                mask,
            ]);
        }
        strings.extend(name.bytes());
        strings.push(0);
    }
    let mut bytes = vec![];
    let count = rows.len() as u32;
    bytes.extend(count.to_le_bytes());
    bytes.extend(8u32.to_le_bytes());
    for mut row in rows {
        row[0] += 8 + count * if primitive { 32 } else { 24 };
        if primitive {
            bytes.extend(0u32.to_le_bytes());
        }
        bytes.extend(row.into_iter().flat_map(u32::to_le_bytes));
        if primitive {
            bytes.extend(0u32.to_le_bytes());
        }
    }
    bytes.extend(strings);
    bytes.resize(bytes.len().next_multiple_of(4), 0);
    Ok(bytes)
}

// Feed the same signature checks and program writer as standalone shaders.
fn container(
    input: &[u8],
    output: &[u8],
    patch: &[u8],
    primitive: bool,
    root: Option<&[u8]>,
) -> Vec<u8> {
    let count = 3 + usize::from(patch.len() > 8) + usize::from(root.is_some());
    let mut bytes = vec![0; 32 + 4 * count];
    bytes[..4].copy_from_slice(b"DXBC");
    bytes[20..24].copy_from_slice(&1u32.to_le_bytes());
    bytes[28..32].copy_from_slice(&(count as u32).to_le_bytes());
    for (i, (tag, part)) in [(b"ISGN", input), (b"OSGN", output), (b"SHEX", &[][..])]
        .into_iter()
        .chain((patch.len() > 8).then_some((if primitive { b"PSG1" } else { b"PCSG" }, patch)))
        .chain(root.map(|part| (b"RTS0", part)))
        .enumerate()
    {
        let offset = bytes.len() as u32;
        bytes[32 + 4 * i..][..4].copy_from_slice(&offset.to_le_bytes());
        bytes.extend(tag);
        bytes.extend((part.len() as u32).to_le_bytes());
        bytes.extend(part);
    }
    let len = bytes.len() as u32;
    bytes[24..28].copy_from_slice(&len.to_le_bytes());
    bytes
}

pub(super) enum MeshBody {
    Mesh(Box<super::MeshShader>),
    Amplification(super::Amplification),
}

#[derive(Clone, Copy)]
pub(crate) enum MeshInputs<'a> {
    Stream {
        amplification: &'a [u8],
        mesh: &'a [u8],
        pixel: &'a [u8],
    },
    Program {
        amplification: Option<&'a Export>,
        mesh: &'a Export,
        pixel: Option<&'a Export>,
    },
}

impl<'a> MeshInputs<'a> {
    pub(crate) fn bytecodes(self) -> [&'a [u8]; 3] {
        match self {
            Self::Stream {
                amplification,
                mesh,
                pixel,
            } => [amplification, mesh, pixel],
            Self::Program {
                amplification,
                mesh,
                pixel,
            } => [
                amplification.map_or(&[], |e| e.code.as_slice()),
                &mesh.code,
                pixel.map_or(&[], |e| e.code.as_slice()),
            ],
        }
    }

    pub(crate) fn library_names(self) -> Option<[&'a str; 2]> {
        let Self::Program {
            amplification,
            mesh,
            ..
        } = self
        else {
            return None;
        };
        let name = |stage: &'a Export| stage.mesh.as_ref().map_or("", |_| stage.name.as_str());
        let names = [amplification.map_or("", name), name(mesh)];
        (names != ["", ""]).then_some(names)
    }

    pub(crate) fn resolve(self) -> Result<(super::MeshShader, Option<super::Amplification>)> {
        let [amp, code, pixel] = self.bytecodes();
        let (mesh, parent) = match self {
            Self::Stream { .. } => {
                super::MeshShader::validate_pixel(pixel)?;
                (None, None)
            }
            Self::Program {
                amplification,
                mesh,
                ..
            } => (
                mesh.mesh.as_ref(),
                amplification.and_then(|e| e.mesh.as_ref()),
            ),
        };
        let mesh = match mesh {
            Some(MeshBody::Mesh(m)) => (**m).clone(),
            None => super::MeshShader::parse(code)?,
            _ => return Err(invalid(0)),
        };
        let parent = match parent {
            Some(MeshBody::Amplification(a)) if a.payload_bytes == mesh.payload_bytes => {
                Some(a.clone())
            }
            None if amp.is_empty() && mesh.payload_bytes == 0 => None,
            None if !amp.is_empty() => Some(super::Amplification::parse(amp, mesh.payload_bytes)?),
            _ => return Err(invalid(0)),
        };
        Ok((mesh, parent))
    }
}
