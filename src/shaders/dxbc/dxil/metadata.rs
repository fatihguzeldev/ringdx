//! Named metadata uses zero-based node IDs. Within a node zero means null,
//! and every other operand is a one-based reference, including forward edges.
use super::{Result, ShaderError, Value, bitcode::Record};
use std::collections::BTreeMap;

pub(super) fn string(words: &[u64], at: usize) -> Result<String> {
    let bytes = words
        .iter()
        .copied()
        .map(u8::try_from)
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(|_| invalid(at))?;
    String::from_utf8(bytes).map_err(|_| invalid(at))
}

fn invalid(at: usize) -> ShaderError {
    ShaderError::invalid(at, "invalid DXIL metadata")
}

pub(super) struct Metadata<'a> {
    nodes: Vec<&'a Record>,
    names: BTreeMap<String, &'a [u64]>,
    values: &'a [Value],
    offset: usize,
}

impl<'a> Metadata<'a> {
    pub fn new(records: &'a [Record], values: &'a [Value], offset: usize) -> Result<Self> {
        let mut nodes = vec![];
        let mut names = BTreeMap::new();
        let mut name = None;
        for r in records.iter().filter(|r| r.block == 15) {
            match (r.code, r.args.as_slice()) {
                (4, args) => name = Some(string(args, r.offset)?),
                (10, ids) => {
                    let key = name.take().ok_or_else(|| invalid(r.offset))?;
                    if matches!(
                        key.as_str(),
                        "dx.entryPoints" | "dx.shaderModel" | "dx.version" | "dx.subobjects"
                    ) && names.insert(key, ids).is_some()
                    {
                        return Err(invalid(r.offset));
                    }
                }
                (6, _) => {}
                _ => nodes.push(r),
            }
        }
        Ok(Self {
            nodes,
            names,
            values,
            offset,
        })
    }
    fn record(&self, id: u64) -> Result<&'a Record> {
        usize::try_from(id)
            .ok()
            .and_then(|n| n.checked_sub(1))
            .and_then(|n| self.nodes.get(n))
            .copied()
            .ok_or_else(|| invalid(self.offset))
    }
    pub fn node(&self, id: u64) -> Result<&'a [u64]> {
        if id == 0 {
            return Ok(&[]);
        }
        let r = self.record(id)?;
        if !matches!(r.code, 3 | 5) {
            return Err(invalid(r.offset));
        }
        Ok(&r.args)
    }
    pub fn named(&self, name: &str) -> Result<&'a [u64]> {
        let [id] = *self.names.get(name).ok_or_else(|| invalid(self.offset))? else {
            return Err(invalid(self.offset));
        };
        self.node(id.checked_add(1).ok_or_else(|| invalid(self.offset))?)
    }
    pub fn entries(&self) -> Result<&'a [u64]> {
        if self.names.contains_key("dx.subobjects") {
            return Err(ShaderError::unsupported(
                self.offset,
                "DXIL library subobjects",
            ));
        }
        self.names
            .get("dx.entryPoints")
            .copied()
            .ok_or_else(|| invalid(self.offset))
    }
    pub fn text(&self, id: u64) -> Result<String> {
        let r = self.record(id)?;
        if r.code != 1 {
            return Err(invalid(r.offset));
        }
        string(&r.args, r.offset)
    }
    pub fn value(&self, id: u64) -> Result<Value> {
        let r = self.record(id)?;
        let (2, [_ty, index]) = (r.code, r.args.as_slice()) else {
            return Err(invalid(r.offset));
        };
        self.values
            .get(usize::try_from(*index).map_err(|_| invalid(r.offset))?)
            .copied()
            .ok_or_else(|| invalid(r.offset))
    }
    pub fn number(&self, id: u64) -> Result<u32> {
        self.value(id)?.number(self.offset)
    }
    pub fn shader_flags(&self, properties: u64) -> Result<u64> {
        let Some(id) = self.property_id(properties, 0)? else {
            return Ok(0);
        };
        match self.value(id)? {
            Value::Int64(bits) => Ok(bits),
            _ => Err(invalid(self.offset)),
        }
    }

    pub fn property(&self, id: u64, tag: u32) -> Result<&'a [u64]> {
        self.node(
            self.property_id(id, tag)?
                .ok_or_else(|| invalid(self.offset))?,
        )
    }

    pub fn property_id(&self, id: u64, tag: u32) -> Result<Option<u64>> {
        let props = self.node(id)?;
        let mut found = None;
        if !props.len().is_multiple_of(2) {
            return Err(invalid(self.offset));
        }
        for pair in props.chunks_exact(2) {
            if self.number(pair[0])? == tag && found.replace(pair[1]).is_some() {
                return Err(invalid(self.offset));
            }
        }
        Ok(found)
    }
}
