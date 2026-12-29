use super::*;

fn value(fields: &Fields, tag: u32, offset: usize, default: u32) -> u32 {
    match fields.get(&tag).map(Rc::as_ref) {
        Some(Field::Fields(data) | Field::Fixed(_, data)) => word(data, offset),
        _ => default,
    }
}

fn linkage(fields: &Fields, tag: u32) -> Option<&Linkage> {
    if let Field::Linkage(values) = fields.get(&tag)?.as_ref() {
        Some(values)
    } else {
        None
    }
}

fn user_semantics(inputs: &[dxbc::Input]) -> Linkage {
    let mut result = Linkage::new();
    for input in inputs
        .iter()
        .filter(|e| e.system_value == dxbc::SystemValue::Arbitrary)
    {
        *result
            .entry((input.semantic.to_ascii_uppercase(), input.semantic_index))
            .or_default() |= input.mask;
    }
    result
}

fn check_linkage(declared: &Linkage, actual: &[dxbc::Input], exact: bool) -> Result<()> {
    let mut unmatched = user_semantics(actual);
    for (key, mask) in declared {
        if !key.0.starts_with("SV_") {
            let remaining = unmatched.get_mut(key).ok_or(INVALID)?;
            if *mask & !*remaining != 0 {
                return Err(INVALID);
            }
            *remaining &= !*mask;
        }
    }
    if exact && unmatched.values().any(|&m| m != 0) {
        return Err(INVALID);
    }
    Ok(())
}

// Pixel partial field offsets 16..44 name late-linkable subobjects in SDK order.
const PIXEL_FIELDS: [u32; 7] = [17, 15, 16, 24, 23, 22, 18];
fn canonical(tag: u32) -> u32 {
    if matches!(tag, 27 | 30) { 18 } else { tag }
}

impl Part {
    fn can_override(&self, tag: u32) -> bool {
        let tag = canonical(tag);
        if self.kind == 1 {
            return match tag {
                19 => value(&self.fields, 40, 4, 0) != 0,
                21 | 28 => false,
                _ => true,
            };
        }
        PIXEL_FIELDS
            .iter()
            .position(|&t| t == tag)
            .is_none_or(|i| value(&self.fields, 41, 16 + i * 4, 0) != 0)
    }
    pub(super) fn new(kind: u32, exports: Vec<&Export>, fields: Fields) -> Result<Self> {
        let mut stages = Vec::new();
        let mut present = BTreeSet::new();
        for export in exports {
            let Export::Shader(stage) = export else {
                return Err(INVALID);
            };
            if !present.insert(stage.shader.stage) {
                return Err(INVALID);
            }
            stages.push(stage.clone());
        }
        if kind == 1 {
            let vs = present.contains(&1);
            let ms = present.contains(&13);
            if vs == ms
                || present.iter().any(|s| !matches!(s, 1 | 13 | 14))
                || !ms && present.contains(&14)
                || fields
                    .keys()
                    .any(|tag| !matches!(tag, 19..=21 | 28 | 38 | 40))
                || !ms && !fields.contains_key(&21)
                || ms && fields.contains_key(&19)
                || fields.contains_key(&19) && value(&fields, 40, 4, 0) != 0
            {
                return Err(INVALID);
            }
            let stage = stages
                .iter()
                .find(|s| s.shader.stage != 14)
                .ok_or(INVALID)?;
            if let Some(link) = linkage(&fields, 38) {
                check_linkage(link, &stage.shader.outputs, false)?;
            }
        } else {
            if present != BTreeSet::from([0])
                || fields
                    .keys()
                    .any(|tag| !matches!(tag,15..=18|21..=24|27|30|39|41))
            {
                return Err(INVALID);
            }
            if let Some(link) = linkage(&fields, 39) {
                check_linkage(link, &stages[0].shader.inputs, true)?;
            }
            for (i, tag) in PIXEL_FIELDS.iter().enumerate() {
                if value(&fields, 41, 16 + i * 4, 0) != 0
                    && fields.keys().any(|&k| canonical(k) == *tag)
                {
                    return Err(INVALID);
                }
            }
        }
        if !matches!(value(&fields, 21, 0, 3), 1..=3)
            || stages.iter().any(|stage| stage.root != stages[0].root)
        {
            return Err(INVALID);
        }
        Ok(Self {
            kind,
            stages,
            fields,
        })
    }
}

pub(super) fn combine(
    cache: &mut cache::Cache,
    h: &impl Host,
    device: &api::Device,
    exports: Vec<&Export>,
    mut fields: Fields,
) -> Result<cache::Linked> {
    if fields.keys().any(|&k| k >= 38) {
        return Err(INVALID);
    }
    let mut stages = [None; 15];
    let mut root = None;
    let mut pre = None;
    let mut ps = None;
    for export in exports {
        let shaders = match export {
            Export::Shader(stage) => std::slice::from_ref(stage),
            Export::Part(part) => {
                let slot = if part.kind == 1 { &mut pre } else { &mut ps };
                if slot.replace(part.as_ref()).is_some()
                    || fields.keys().any(|&k| !part.can_override(k))
                {
                    return Err(INVALID);
                }
                &part.stages
            }
        };
        for stage in shaders {
            let slot = stages.get_mut(stage.shader.stage as usize).ok_or(INVALID)?;
            if slot.replace(stage.shader.as_ref()).is_some()
                || root.as_ref().is_some_and(|r| r != &stage.root)
            {
                return Err(INVALID);
            }
            root.get_or_insert_with(|| stage.root.clone());
        }
    }
    let root = root.ok_or(INVALID)?;
    let code = |slot: usize| stages[slot].map_or(&[][..], |s| s.code.as_slice());
    if stages[5].is_some() {
        if !fields.is_empty() || stages.iter().flatten().count() != 1 {
            return Err(INVALID);
        }
        return cache.link(h, device, root, cache::Source::Compute(code(5)), None);
    }
    if stages[1].is_some() == stages[13].is_some() || stages[13].is_none() && stages[14].is_some() {
        return Err(INVALID);
    }
    if let Some(part) = pre {
        if value(&part.fields, 40, 0, 0) != 0 && stages[0].is_some()
            || stages[2..=4].iter().any(Option::is_some)
        {
            return Err(INVALID);
        }
        if let Some(link) = linkage(&part.fields, 38) {
            check_linkage(link, &stages[0].ok_or(INVALID)?.inputs, true)?;
        }
    }
    for part in [pre, ps].into_iter().flatten() {
        for (&tag, field) in &part.fields {
            if tag >= 38 || part.kind == 2 && tag == 21 {
                continue;
            }
            if fields.insert(tag, field.clone()).is_some() {
                return Err(INVALID);
            }
        }
    }
    let topology = value(&fields, 21, 0, 3);
    if ps.is_some_and(|part| value(&part.fields, 21, 0, 3) != topology) {
        return Err(INVALID);
    }
    let mut stream = stream::Stream::default();
    let mut inputs = &[][..];
    let mut seen = BTreeSet::new();
    for (&tag, field) in &fields {
        if !seen.insert(canonical(tag)) {
            return Err(INVALID);
        }
        match field.as_ref() {
            Field::Fixed(index, bytes) => stream.0[*index] = Some(bytes),
            Field::Layout(elements) => inputs = elements.as_slice(),
            _ => return Err(INVALID),
        }
    }
    let width = memory::pointer_bytes(h);
    let desc = stream.graphics(width)?;
    let layout = graphics::Layout::new(width);
    let output = layout.output(h, &desc)?;
    if let Some(part) = ps
        && part.fields.contains_key(&41)
    {
        let field = |offset| value(&part.fields, 41, offset, 0);
        let line = if word(&desc, layout.raster + 28) != 0 {
            2
        } else {
            u32::from(word(&desc, layout.raster + 32) != 0)
        };
        if field(0) != line
            || field(4) != output.raster.forced_sample_count
            || (field(8) != 0) != output.alpha_to_coverage
            || (field(12) != 0) != output.outputs[0].uses_second_source()
        {
            return Err(INVALID);
        }
    }
    if stages[13].is_some() {
        if !inputs.is_empty()
            || stages[2..=4].iter().any(Option::is_some)
            || output.strip_cut.is_some()
        {
            return Err(INVALID);
        }
        return cache.link(
            h,
            device,
            root,
            cache::Source::Mesh {
                stages: dxbc::MeshInputs::Program {
                    amplification: stages[14],
                    mesh: stages[13].ok_or(INVALID)?,
                    pixel: stages[0],
                },
                output,
            },
            None,
        );
    }
    cache.link(
        h,
        device,
        root,
        cache::Source::Graphics {
            shaders: api::ShaderSet {
                vertex: code(1),
                pixel: code(0),
                geometry: code(2),
                hull: code(3),
                domain: code(4),
                outputs: &[],
                strides: &[],
                rasterized: Some(0),
            },
            topology,
            elements: inputs,
            output,
        },
        None,
    )
}
