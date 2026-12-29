use super::*;

struct Reader<'a, H> {
    h: &'a H,
    width: usize,
    base: u64,
    count: usize,
}

struct Definition {
    name: String,
    kind: u32,
    exports: Vec<String>,
    refs: Vec<usize>,
}

impl<H: Host> Reader<'_, H> {
    fn ptr(&self, bytes: &[u8], i: usize) -> u64 {
        memory::at_pointer(self.h, bytes, i * self.width)
    }
    fn names(&self, data: &[u8], i: usize) -> Result<Vec<String>> {
        let count = word(data, i * self.width);
        if count > 4096 {
            return Err(INVALID);
        }
        memory::pointers(self.h, self.ptr(data, i + 1), count)?
            .map(|p| name(self.h, p?))
            .collect()
    }
    fn aliases(&self, data: &[u8], i: usize) -> Result<Vec<(String, String)>> {
        let n = word(data, i * self.width) as usize;
        if n == 0 {
            return Ok(Vec::new());
        }
        if n > 4096 {
            return Err(INVALID);
        }
        let stride = self.width * 3;
        let records = memory::read_vec(self.h, self.ptr(data, i + 1), stride * n)?;
        records
            .chunks_exact(stride)
            .map(|e| {
                if word(e, 2 * self.width) != 0 {
                    return Err(INVALID);
                }
                let alias = name(self.h, self.ptr(e, 0))?;
                let original = match self.ptr(e, 1) {
                    0 => alias.clone(),
                    ptr => name(self.h, ptr)?,
                };
                Ok((alias, original))
            })
            .collect()
    }
    fn index(&self, ptr: u64) -> Result<usize> {
        let offset = ptr.checked_sub(self.base).ok_or(INVALID)?;
        let stride = 2 * self.width as u64;
        if !offset.is_multiple_of(stride) || offset / stride >= self.count as u64 {
            return Err(INVALID);
        }
        Ok((offset / stride) as usize)
    }
    fn program(&self, ptr: u64, partial: bool) -> Result<Definition> {
        let w = self.width;
        let data = memory::read_vec(self.h, ptr, w * if partial { 6 } else { 5 })?;
        let count = word(&data, 3 * w);
        if count as usize > self.count || count > 32 || word(&data, w) > 8 {
            return Err(INVALID);
        }
        let refs = memory::pointers(self.h, self.ptr(&data, 4), count)?
            .map(|p| self.index(p?))
            .collect::<Result<_>>()?;
        let kind = if partial {
            let kind = word(&data, w * 5);
            if !(1..=2).contains(&kind) {
                return Err(INVALID);
            }
            kind
        } else {
            0
        };
        Ok(Definition {
            name: name(self.h, self.ptr(&data, 0))?,
            kind,
            exports: self.names(&data, 1)?,
            refs,
        })
    }
    fn linkage(&self, p: u64) -> Result<Linkage> {
        let w = self.width;
        let data = memory::read_vec(self.h, p, 2 * w)?;
        let count = word(&data, w) as usize;
        if count > 128 {
            return Err(INVALID);
        }
        let mut result = Linkage::new();
        if count == 0 {
            return Ok(result);
        }
        let raw = memory::read_vec(self.h, self.ptr(&data, 0), count * (w + 8))?;
        for e in raw.chunks_exact(w + 8) {
            let semantic =
                super::super::super::shaders::string(self.h, self.ptr(e, 0))?.to_ascii_uppercase();
            let (start, n) = (e[w + 4], e[w + 5]);
            if semantic.is_empty() || n == 0 || n > 4 || start > 4 - n {
                return Err(INVALID);
            }
            let mask = ((1 << n) - 1) << start;
            let previous = result.entry((semantic, word(e, w))).or_default();
            if *previous & mask != 0 {
                return Err(INVALID);
            }
            *previous |= mask;
        }
        Ok(result)
    }
    fn field(&self, tag: u32, p: u64) -> Result<Field> {
        let w = self.width;
        let stream_tag = match tag {
            19 => {
                let desc = memory::read_vec(self.h, p, 2 * w)?;
                return Ok(Field::Layout(graphics::elements(
                    self.h,
                    self.ptr(&desc, 0),
                    word(&desc, w),
                )?));
            }
            15..=24 => tag - 7,
            26..=28 => tag - 6,
            30 => 26,
            38 | 39 => return Ok(Field::Linkage(self.linkage(p)?)),
            40 | 41 => {
                let raw = memory::read_vec(self.h, p, if tag == 40 { 8 } else { 44 })?;
                let start = if tag == 40 { 0 } else { 8 };
                if raw[start..].chunks_exact(4).any(|b| word(b, 0) > 1) {
                    return Err(INVALID);
                }
                return Ok(Field::Fields(raw));
            }
            2 | 8..=14 | 32 | 33 | 36 | 42 | 43 => return Err(Error::UNSUPPORTED),
            _ => return Err(INVALID),
        } as usize;
        let (_, size) = stream::shape(stream_tag, w)?;
        let bytes = memory::read_vec(self.h, p, size)?;
        if tag == 28 && (word(&bytes, 0) != 0 || word(&bytes, 2 * w) != 0) {
            return Err(Error::UNSUPPORTED);
        }
        Ok(Field::Fixed(stream_tag, bytes))
    }
}

pub(super) fn read(
    process: &mut Process,
    h: &impl Host,
    device: &api::Device,
    p: u64,
) -> Result<Programs> {
    let w = memory::pointer_bytes(h);
    let desc = memory::read_vec(h, p, 8 + w)?;
    let count = word(&desc, 4) as usize;
    let base = memory::at_pointer(h, &desc, 8);
    if !(1..=4096).contains(&count) {
        return Err(INVALID);
    }
    let reader = Reader {
        h,
        width: w,
        base,
        count,
    };
    let collection = match word(&desc, 0) {
        0 => true,
        4 => false,
        3 => return Err(Error::UNSUPPORTED),
        _ => return Err(INVALID),
    };
    let mut state = Programs {
        collection,
        ..Default::default()
    };
    let mut roots = BTreeMap::new();
    let mut assigned = BTreeSet::new();
    let mut explicit_default = None;
    let mut associates = BTreeMap::new();
    let mut shaders = BTreeMap::new();
    let mut fields = BTreeMap::new();
    let mut programs = Vec::new();
    let mut seen = BTreeSet::new();
    let mut budget = 64 * 1024 * 1024usize;
    let raw = memory::read_vec(h, base, count * 2 * w)?;
    for (i, record) in raw.chunks_exact(2 * w).enumerate() {
        let tag = word(record, 0);
        let p = reader.ptr(record, 1);
        match tag {
            0 | 3 => {
                if !seen.insert(tag) {
                    return Err(INVALID);
                }
                let flags = u32::from_le_bytes(memory::read(h, p)?);
                if tag == 3 && flags > 1 {
                    return Err(INVALID);
                }
                if tag == 0 && flags & !0x60a != 0 {
                    return Err(Error::UNSUPPORTED);
                }
            }
            1 | 31 => {
                let root = if tag == 1 {
                    process.root12(h, device, memory::pointer(h, p)?)?
                } else {
                    let bytes = memory::read_vec(h, p, 2 * w)?;
                    process.pipeline_root12(h, device, 0, Some(&bytes), &[])?
                };
                roots.insert(i, root);
            }
            5 => {
                let data = memory::read_vec(h, p, 4 * w)?;
                let size = reader.ptr(&data, 1);
                budget = budget
                    .checked_sub(usize::try_from(size).map_err(|_| INVALID)?)
                    .ok_or(Error::OUT_OF_MEMORY)?;
                let code = pipeline::bytecode(h, reader.ptr(&data, 0), size)?;
                let aliases = reader.aliases(&data, 2)?;
                let requested = aliases.iter().map(|(_, s)| s.as_str()).collect();
                let exports = Shader::parse(code, &requested)
                    .map_err(api::Error::from)?
                    .into_iter()
                    .map(|s| (s.name.clone(), Rc::new(s)))
                    .collect::<BTreeMap<_, _>>();
                // Charge expanded library stages once, regardless of alias count.
                let expanded = exports
                    .values()
                    .map(|shader| shader.code.len())
                    .sum::<usize>();
                budget = budget
                    .checked_sub(expanded.saturating_sub(size as usize))
                    .ok_or(Error::OUT_OF_MEMORY)?;
                let mut add = |key, shader| {
                    if shaders.len() >= 4096 || shaders.insert(key, shader).is_some() {
                        return Err(INVALID);
                    }
                    Ok(())
                };
                if aliases.is_empty() {
                    for (key, shader) in exports {
                        add(key, shader)?;
                    }
                } else {
                    for (alias, original) in aliases {
                        let shader = if original == "*" && exports.len() == 1 {
                            exports.values().next()
                        } else {
                            exports.get(&original)
                        }
                        .ok_or(INVALID)?;
                        let key = if alias == "*" {
                            shader.name.clone()
                        } else {
                            alias
                        };
                        add(key, shader.clone())?;
                    }
                }
            }
            6 => {
                let data = memory::read_vec(h, p, 3 * w)?;
                let Object::State(src) =
                    process.explicit_object(h, reader.ptr(&data, 0), Interface::StateObject12)?
                else {
                    return Err(INVALID);
                };
                if !src.value.collection || !device.same_object(&src.device) {
                    return Err(INVALID);
                }
                let aliases = reader.aliases(&data, 1)?;
                if aliases.is_empty() {
                    for (key, value) in &src.value.exports {
                        state.add(key.clone(), value.clone())?;
                    }
                } else {
                    for (alias, original) in aliases {
                        state.add(
                            alias,
                            src.value.exports.get(&original).ok_or(INVALID)?.clone(),
                        )?;
                    }
                }
            }
            7 => {
                let data = memory::read_vec(h, p, w * 3)?;
                let index = reader.index(reader.ptr(&data, 0))?;
                if !assigned.insert(index) {
                    return Err(INVALID);
                }
                let names = reader.names(&data, 1)?;
                if names.is_empty() && explicit_default.replace(index).is_some() {
                    return Err(INVALID);
                }
                for key in names {
                    if associates.len() >= 4096 || associates.insert(key, index).is_some() {
                        return Err(INVALID);
                    }
                }
            }
            29 | 37 => programs.push(reader.program(p, tag == 37)?),
            _ => {
                fields.insert(i, (tag, Rc::new(reader.field(tag, p)?)));
            }
        }
    }
    if !assigned.iter().all(|i| roots.contains_key(i)) {
        return Err(INVALID);
    }
    let mut default = explicit_default.map(|i| roots[&i].clone());
    for (i, root) in &roots {
        if !assigned.contains(i) && default.replace(root.clone()).is_some() {
            return Err(INVALID);
        }
    }
    for (key, shader) in shaders {
        let root = associates
            .remove(&key)
            .map(|i| roots[&i].clone())
            .or_else(|| default.clone());
        let embedded = dxbc::root_signature(&shader.code)
            .map_err(api::Error::from)?
            .map(|_| Signature::parse(device, &shader.code))
            .transpose()?;
        if root.is_some() && embedded.is_some() && root != embedded {
            return Err(INVALID);
        }
        state.add(
            key,
            Export::Shader(Stage {
                shader,
                root: root.or(embedded).ok_or(INVALID)?,
            }),
        )?;
    }
    if !associates.is_empty() {
        return Err(INVALID);
    }
    programs.sort_by_key(|p| p.kind == 0);
    for def in programs {
        let mut selected = Fields::new();
        for index in def.refs {
            let (tag, field) = fields.get(&index).ok_or(INVALID)?;
            if selected.insert(*tag, field.clone()).is_some() {
                return Err(INVALID);
            }
        }
        if state.exports.contains_key(&def.name) || state.pipelines.contains_key(&def.name) {
            return Err(INVALID);
        }
        let imports = def
            .exports
            .iter()
            .map(|key| state.exports.get(key).ok_or(INVALID))
            .collect::<Result<Vec<_>>>()?;
        if def.kind != 0 {
            let part = Part::new(def.kind, imports, selected)?;
            state.add(def.name, Export::Part(Rc::new(part)))?;
        } else {
            if collection {
                return Err(Error::UNSUPPORTED);
            }
            let pipeline =
                link::combine(&mut process.explicit.cache, h, device, imports, selected)?;
            state.pipelines.insert(def.name, state.by_index.len());
            state.by_index.push(pipeline);
        }
    }
    if !collection && state.pipelines.is_empty() || collection && state.exports.is_empty() {
        return Err(INVALID);
    }
    Ok(state)
}
