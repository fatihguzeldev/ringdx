//! DXIL addresses an element by ID, then by row and column within the
//! element. Container signatures flatten rows into individual registers.
use super::{Result, ShaderError, Value, metadata::Metadata};
use crate::shaders::dxbc::{ComponentType, Input, SystemValue, TessellationDomain};

#[derive(Default)]
pub(super) struct Signature(Vec<Element>);
struct Element {
    first: u32,
    rows: u32,
    col: u32,
    cols: u32,
    component: ComponentType,
    system: SystemValue,
}

pub(super) fn scalar_output(system: SystemValue) -> Option<u32> {
    let file = match system {
        SystemValue::Depth => 12,
        SystemValue::DepthGreaterEqual => 38,
        SystemValue::DepthLessEqual => 39,
        SystemValue::Coverage => 15,
        SystemValue::StencilRef => 41,
        _ => return None,
    };
    Some(file << 12 | 1)
}

impl Signature {
    fn access(&self, id: Value, row: Value, col: Value, at: usize) -> Result<(&Element, u32, u32)> {
        let invalid = || ShaderError::invalid(at, "DXIL signature access");
        let element = self.0.get(id.number(at)? as usize).ok_or_else(invalid)?;
        let row = row.number(at)?;
        let col = col.number(at)?;
        if row >= element.rows || col >= element.cols {
            return Err(invalid());
        }
        Ok((element, row, element.col + col))
    }

    pub fn location(
        &self,
        id: Value,
        row: Value,
        col: Value,
        at: usize,
    ) -> Result<(u32, u32, bool)> {
        let (element, row, lane) = self.access(id, row, col, at)?;
        if element.first == u32::MAX {
            return Err(ShaderError::invalid(at, "DXIL signature access"));
        }
        Ok((
            element.first + row,
            lane,
            element.component == ComponentType::Float,
        ))
    }

    pub fn destination(
        &self,
        id: Value,
        row: Value,
        col: Value,
        at: usize,
    ) -> Result<(u32, Option<u32>, bool)> {
        let (element, row, lane) = self.access(id, row, col, at)?;
        if element.first == u32::MAX {
            let token = scalar_output(element.system)
                .ok_or_else(|| ShaderError::invalid(at, "DXIL output access"))?;
            return Ok((token, None, element.component == ComponentType::Float));
        }
        let token = 0x0010_2002 | (16 << lane);
        Ok((
            token,
            Some(element.first + row),
            element.component == ComponentType::Float,
        ))
    }

    pub fn signed(&self, id: Value, at: usize) -> Result<bool> {
        self.0
            .get(id.number(at)? as usize)
            .map(|v| v.component == ComponentType::Sint)
            .ok_or_else(|| ShaderError::invalid(at, "DXIL output access"))
    }

    pub fn mesh_cull(&self, id: Value, row: Value, col: Value, at: usize) -> Result<bool> {
        Ok(self
            .0
            .get(id.number(at)? as usize)
            .is_some_and(|e| e.first == u32::MAX)
            && row.number(at)? == 0
            && col.number(at)? == 0)
    }

    pub fn declare(
        md: &Metadata<'_>,
        id: u64,
        mut slots: &[Input],
        at: usize,
        mut emit: impl FnMut(&Input, u32) -> Result<()>,
    ) -> Result<Self> {
        let invalid = || ShaderError::invalid(at, "DXIL signature disagrees with container");
        let mut elements = Vec::new();
        for (i, &node) in md.node(id)?.iter().enumerate() {
            let [index, name, _, _, indices, mode, rows, cols, first, col, ..] = *md.node(node)?
            else {
                return Err(invalid());
            };
            let (rows, cols, first, col) = (
                md.number(rows)?,
                md.number(cols)?,
                md.number(first)?,
                md.number(col)?,
            );
            // Some system values have no register in the DXIL signature.
            let col = if first == u32::MAX
                && col == 255
                && rows == 1
                && cols == 1
                && slots.first().is_some_and(|s| {
                    matches!(
                        s.system_value,
                        SystemValue::PrimitiveId | SystemValue::SampleIndex
                    ) || scalar_output(s.system_value).is_some()
                        || s.semantic.eq_ignore_ascii_case("SV_CullPrimitive")
                }) {
                0
            } else {
                col
            };
            if md.number(index)? as usize != i
                || rows == 0
                || rows as usize > slots.len()
                || !(1..=4).contains(&cols)
                || col > 4 - cols
            {
                return Err(invalid());
            }
            let (group, rest) = slots.split_at(rows as usize);
            slots = rest;
            let indices = md.node(indices)?;
            let name = md.text(name)?;
            if indices.len() != group.len() {
                return Err(invalid());
            }
            for (row, (slot, &semantic)) in group.iter().zip(indices).enumerate() {
                if first.checked_add(row as u32) != Some(slot.location)
                    || ((1u32 << cols) - 1) << col != slot.mask as u32
                    || !name.eq_ignore_ascii_case(&slot.semantic)
                    || md.number(semantic)? != slot.semantic_index
                    || group[0].component_type != slot.component_type
                {
                    return Err(invalid());
                }
                emit(slot, md.number(mode)?)?;
            }
            elements.push(Element {
                first,
                rows,
                col,
                cols,
                system: group[0].system_value,
                component: group[0].component_type,
            });
        }
        if !slots.is_empty() {
            return Err(invalid());
        }
        Ok(Self(elements))
    }
}

pub(super) fn declare_register(
    words: &mut Vec<u32>,
    slot: &Input,
    code: u32,
    file: u32,
    width: Option<u32>,
    domain: Option<TessellationDomain>,
    at: usize,
) -> Result<()> {
    let system = match slot.system_value {
        SystemValue::Arbitrary | SystemValue::Target => 0,
        SystemValue::Position => 1,
        SystemValue::ClipDistance => 2,
        SystemValue::CullDistance => 3,
        SystemValue::RenderTargetArrayIndex => 4,
        SystemValue::ViewportArrayIndex => 5,
        SystemValue::VertexId => 6,
        SystemValue::PrimitiveId => 7,
        SystemValue::InstanceId => 8,
        SystemValue::FrontFace => 9,
        SystemValue::SampleIndex => 10,
        SystemValue::TessFactor | SystemValue::InsideTessFactor => {
            let domain =
                domain.ok_or_else(|| ShaderError::invalid(at, "missing tessellation domain"))?;
            (11..=22)
                .find(|&value| {
                    domain.factor_system(value) == Some((slot.system_value, slot.semantic_index))
                })
                .ok_or_else(|| ShaderError::invalid(at, "invalid tessellation factor"))?
        }
        _ => return Err(ShaderError::unsupported(at, "DXIL system semantic")),
    };
    let dimensions = 1 + u32::from(width.is_some());
    let reg = dimensions << 20 | 2 | file << 12 | (slot.mask as u32) << 4;
    let length = 2 + dimensions + u32::from(system != 0);
    let opcode = if system == 0 { code } else { code + 2 };
    words.extend([opcode | length << 24, reg]);
    words.extend(width);
    words.push(slot.location);
    if system != 0 {
        words.push(system);
    }
    Ok(())
}
