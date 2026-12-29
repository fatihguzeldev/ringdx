//! Bounded .x records. Only the host resolves external names and resources.
mod decode;
mod save;
use super::*;
use decode::Record;
pub use save::Format;
use std::io::Read;
pub(super) const MAX_BYTES: usize = 64 * 1024 * 1024;
pub enum Source<'a> {
    Memory(&'a [u8]),
    Stream(&'a mut dyn Read),
    File(&'a str),
    Resource(u64),
    Url(&'a str),
}
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum Selection<'a> {
    #[default]
    All,
    First,
    Name(&'a str),
    Position(usize),
    Guid(u128),
}
pub trait Files {
    fn open(&mut self, _source: Source<'_>) -> Result<Box<dyn Read>> {
        Err(Error::FILE_NOT_FOUND)
    }
    fn texture(&mut self, _name: &str) -> Result<Pixels> {
        Err(Error::FILE_NOT_FOUND)
    }
}
impl Files for () {}
pub struct SceneFile {
    pub root: Frame,
    pub animations: Vec<AnimationSet>,
    pub templates: Vec<String>,
    pub names: Vec<(String, String)>,
    pub selected: Vec<ObjectId>,
}
pub(super) fn read(stream: &mut dyn Read) -> Result<Vec<u8>> {
    let mut bytes = vec![];
    stream
        .take((MAX_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|_| Error::BAD_FILE)?;
    if bytes.len() > MAX_BYTES {
        return Err(Error::BAD_FILE);
    }
    Ok(bytes)
}
struct Numbers<'a>(&'a [f64]);
impl Numbers<'_> {
    fn next(&mut self) -> Result<f64> {
        let (v, tail) = self.0.split_first().ok_or(Error::BAD_FILE)?;
        self.0 = tail;
        Ok(*v)
    }
    fn uint(&mut self) -> Result<usize> {
        let v = self.next()?;
        if v.fract() != 0. || v < 0. || v > u32::MAX as f64 {
            return Err(Error::BAD_FILE);
        }
        Ok(v as usize)
    }
    fn count(&mut self, width: usize) -> Result<usize> {
        let n = self.uint()?;
        if n > self.0.len() / width {
            return Err(Error::BAD_FILE);
        }
        Ok(n)
    }
    fn float(&mut self) -> Result<f32> {
        let x = self.next()? as f32;
        if !x.is_finite() {
            return Err(Error::BAD_FILE);
        }
        Ok(x)
    }
    fn vector<const N: usize>(&mut self) -> Result<[f32; N]> {
        let mut v = [0.; N];
        for value in &mut v {
            *value = self.float()?
        }
        Ok(v)
    }
    fn end(self) -> Result<()> {
        if !self.0.is_empty() {
            return Err(Error::BAD_FILE);
        }
        Ok(())
    }
}
impl Record {
    fn pm_payload<'a>(&'a self, records: &'a [Record]) -> Result<&'a [u8]> {
        let inline = self.child(records, "InlineData")?.ok_or_else(|| {
            if self.children(records, "Url").next().is_some() {
                Error::NO_INTERNET
            } else {
                Error::BAD_PM_DATA
            }
        })?;
        if !self.values.is_empty()
            || !inline.values.is_empty()
            || !inline.strings.is_empty()
            || !inline.children.is_empty()
        {
            return Err(Error::BAD_PM_DATA);
        }
        inline.progressive.as_deref().ok_or(Error::BAD_PM_DATA)
    }
    fn numbers(&self) -> Numbers<'_> {
        Numbers(&self.values)
    }
    fn children<'a>(
        &'a self,
        records: &'a [Record],
        kind: &'a str,
    ) -> impl Iterator<Item = usize> + 'a {
        self.children
            .iter()
            .map(|&id| records[id].reference.unwrap_or(id))
            .filter(move |&id| records[id].kind == kind)
    }
    fn child<'a>(&'a self, records: &'a [Record], kind: &str) -> Result<Option<&'a Record>> {
        let mut children = self.children(records, kind);
        let first = children.next();
        if children.next().is_some() {
            return Err(Error::BAD_FILE);
        }
        Ok(first.map(|i| &records[i]))
    }
}

pub(super) fn pm_payload(bytes: &[u8], selection: Selection<'_>) -> Result<Vec<u8>> {
    let mut records = decode::parse(bytes).map_err(|e| {
        if e == Error::BAD_FILE {
            Error::BAD_PM_DATA
        } else {
            e
        }
    })?;
    let mut objects = records.iter().filter(|r| r.kind == "ProgressiveMesh");
    let pm = match selection {
        Selection::Name(name) => objects.find(|r| r.name == name),
        Selection::Guid(guid) => objects.find(|r| r.guid == Some(guid)),
        Selection::Position(index) => objects.nth(index),
        Selection::First => objects.next(),
        Selection::All => {
            let first = objects.next().ok_or(Error::BAD_PM_DATA)?;
            if objects.next().is_some() {
                return Err(Error::BAD_PM_DATA);
            }
            Some(first)
        }
    }
    .ok_or(Error::NOT_FOUND)?;
    pm.pm_payload(&records)?;
    let index = pm.children(&records, "InlineData").next().unwrap();
    Ok(records[index].progressive.take().unwrap())
}

impl Factory {
    pub fn load_x(&self, bytes: &[u8]) -> Result<SceneFile> {
        self.load(Source::Memory(bytes), Selection::All, 2, &mut ())
    }
    pub fn load(
        &self,
        source: Source<'_>,
        selection: Selection<'_>,
        flags: u32,
        host: &mut impl Files,
    ) -> Result<SceneFile> {
        let source_bits = match source {
            Source::Memory(_) => 2,
            Source::File(_) => 0,
            Source::Resource(_) => 1,
            Source::Stream(_) => 4,
            Source::Url(_) => 8,
        };
        let select_bits = match selection {
            Selection::All => 0,
            Selection::First => 128,
            Selection::Name(_) => 16,
            Selection::Position(_) => 32,
            Selection::Guid(_) => 64,
        };
        if flags & !0x300 != source_bits | select_bits || flags & 0x300 == 0x300 {
            return Err(Error::BAD_VALUE);
        }
        let owned;
        let bytes = match source {
            Source::Memory(b) => b,
            Source::Stream(s) => {
                owned = read(s)?;
                &owned
            }
            Source::Url(_) => return Err(Error::NO_INTERNET),
            request => {
                owned = read(&mut host.open(request)?)?;
                &owned
            }
        };
        let records = decode::parse(bytes)?;
        let selected: Vec<_> = records
            .iter()
            .enumerate()
            .skip(1)
            .filter_map(|(i, r)| {
                if !matches!(
                    r.kind.as_str(),
                    "Frame" | "Mesh" | "ProgressiveMesh" | "AnimationSet"
                ) {
                    return None;
                }
                match selection {
                    Selection::Name(name) => (name == r.name).then_some(i),
                    Selection::Guid(id) => (Some(id) == r.guid).then_some(i),
                    _ => (r.parent == Some(0)).then_some(i),
                }
            })
            .collect();
        let selected = match selection {
            Selection::Position(i) => vec![*selected.get(i).ok_or(Error::NOT_FOUND)?],
            Selection::First => selected.into_iter().take(1).collect(),
            _ => selected,
        };
        if selected.is_empty() && selection != Selection::All {
            return Err(Error::NOT_FOUND);
        }
        // Resolve external images before staging objects. A reentrant host cannot see a half-built graph.
        let mut images = BTreeMap::new();
        for r in &records {
            if r.kind.eq_ignore_ascii_case("TextureFilename") {
                let [name] = r.strings.as_slice() else {
                    return Err(Error::BAD_FILE);
                };
                if !images.contains_key(name) {
                    images.insert(name.clone(), host.texture(name)?);
                }
            }
        }
        let mut progressive = BTreeMap::new();
        for (i, record) in records
            .iter()
            .enumerate()
            .filter(|(_, r)| r.kind == "ProgressiveMesh")
        {
            let mesh = self.create_progressive_mesh()?;
            mesh.load_x(record.pm_payload(&records)?, host)?;
            mesh.set_name(&record.name)?;
            progressive.insert(i, mesh);
        }
        self.assemble(
            &records,
            &selected,
            images,
            &progressive,
            flags & 0x200 != 0,
        )
        .map_err(|err| match err {
            Error::BAD_OBJECT | Error::BAD_VALUE | Error::ELEMENT_IN_USE => Error::BAD_FILE,
            _ => err,
        })
    }
    fn assemble(
        &self,
        records: &[Record],
        selected: &[usize],
        images: BTreeMap<String, Pixels>,
        progressive: &BTreeMap<usize, ProgressiveMesh>,
        copy: bool,
    ) -> Result<SceneFile> {
        let root = self.create_frame(None)?;
        let mut frames = BTreeMap::new();
        let mut materials = BTreeMap::new();
        let mut meshes = BTreeMap::new();
        let mut sets = BTreeMap::new();
        let mut templates = vec![];
        let mut names = vec![];
        let mut textures = BTreeMap::new();
        for (name, pixels) in images {
            let texture = self.create_texture(pixels)?;
            texture.set_name(&name)?;
            textures.insert(name, texture);
        }
        for (i, r) in records.iter().enumerate().skip(1) {
            if !r.name.is_empty() && r.kind != "reference" {
                names.push((r.kind.clone(), r.name.clone()))
            }
            match r.kind.as_str() {
                "template" => templates.push(r.name.clone()),
                "Frame" => {
                    let frame = self.create_frame(None)?;
                    frame.set_name(&r.name)?;
                    if let Some(t) = r.child(records, "FrameTransformMatrix")? {
                        let mut nums = t.numbers();
                        let mut m = IDENTITY;
                        for row in &mut m {
                            *row = nums.vector()?
                        }
                        nums.end()?;
                        frame.set_transform(m, Combine::Replace)?;
                    }
                    frames.insert(i, frame);
                }
                "Material" => {
                    let mut nums = r.numbers();
                    let diffuse = nums.vector()?;
                    let power = nums.float()?;
                    let mut specular = [0.; 4];
                    let mut emissive = [0.; 4];
                    specular[..3].copy_from_slice(&nums.vector::<3>()?);
                    emissive[..3].copy_from_slice(&nums.vector::<3>()?);
                    nums.end()?;
                    let m = self.create_material(crate::direct3d::Material {
                        diffuse,
                        ambient: diffuse,
                        specular,
                        emissive,
                        power,
                    })?;
                    m.set_name(&r.name)?;
                    let texture = r
                        .children
                        .iter()
                        .map(|&i| &records[i])
                        .find(|t| t.kind.eq_ignore_ascii_case("TextureFilename"))
                        .and_then(|t| textures.get(&t.strings[0]))
                        .cloned();
                    materials.insert(
                        i,
                        Appearance {
                            material: Some(m),
                            texture,
                        },
                    );
                }
                _ => (),
            }
        }
        for (i, r) in records.iter().enumerate() {
            match r.kind.as_str() {
                "Mesh" => {
                    meshes.insert(i, self.mesh_record(r, records, &materials)?);
                }
                "AnimationSet" => {
                    let set = self.create_animation_set()?;
                    set.set_name(&r.name)?;
                    for id in r.children(records, "Animation") {
                        let a = &records[id];
                        let frame = a.child(records, "Frame")?.ok_or(Error::BAD_FILE)?;
                        let target = a
                            .children(records, "Frame")
                            .next()
                            .and_then(|i| frames.get(&i))
                            .ok_or(Error::BAD_FILE)?;
                        let animation = self.create_animation(Some(target))?;
                        animation.set_name(if a.name.is_empty() {
                            &frame.name
                        } else {
                            &a.name
                        })?;
                        if let Some(opts) = a.child(records, "AnimationOptions")? {
                            let mut values = opts.numbers();
                            let closed = values.uint()?;
                            let linear = values.uint()?;
                            values.end()?;
                            if closed > 1 || linear > 1 {
                                return Err(Error::BAD_FILE);
                            }
                            animation.set_options(
                                (if closed == 0 { 2 } else { 1 })
                                    | (if linear == 0 { 8 } else { 4 }),
                            )?;
                        }
                        for key in a.children(records, "AnimationKey") {
                            read_keys(&animation, &records[key])?
                        }
                        set.add(&animation)?;
                    }
                    sets.insert(i, set);
                }
                _ => (),
            }
        }
        for (&i, frame) in &frames {
            for &child in &records[i].children {
                let id = records[child].reference.unwrap_or(child);
                if let Some(mesh) = meshes.get(&id) {
                    let m = if copy && id != child {
                        mesh.create_mesh()?
                    } else {
                        mesh.clone()
                    };
                    frame.add_visual(Visual::Mesh(m))?;
                } else if let Some(mesh) = progressive.get(&id) {
                    let m = if copy && id != child {
                        mesh.duplicate()?
                    } else {
                        mesh.clone()
                    };
                    frame.add_visual(Visual::Progressive(m))?;
                } else if let Some(next) = frames.get(&id) {
                    if next.parent().is_some() {
                        return Err(Error::BAD_FILE);
                    }
                    frame.add_child(next)?;
                }
            }
        }
        let mut ids = vec![];
        let mut animations = vec![];
        for id in selected {
            if let Some(frame) = frames.get(id) {
                root.add_child(frame)?;
                ids.push(frame.id())
            } else if let Some(mesh) = meshes.get(id) {
                root.add_visual(Visual::Mesh(mesh.clone()))?;
                ids.push(mesh.id())
            } else if let Some(mesh) = progressive.get(id) {
                root.add_visual(Visual::Progressive(mesh.clone()))?;
                ids.push(mesh.id())
            } else if let Some(set) = sets.get(id) {
                animations.push(set.clone());
                ids.push(set.id())
            }
        }
        Ok(SceneFile {
            root,
            animations,
            templates,
            names,
            selected: ids,
        })
    }
    fn mesh_record(
        &self,
        r: &Record,
        records: &[Record],
        materials: &BTreeMap<usize, Appearance>,
    ) -> Result<Mesh> {
        let mut values = r.numbers();
        let count = values.count(3)?;
        let mut vertices = Vec::new();
        vertices.try_reserve(count)?;
        for _ in 0..count {
            vertices.push(values.vector()?)
        }
        let count = values.count(4)?;
        let mut faces = Vec::new();
        faces.try_reserve(count)?;
        for _ in 0..count {
            let n = values.count(1)?;
            if !(3..=4096).contains(&n) {
                return Err(Error::BAD_FILE);
            }
            let mut corners = Vec::new();
            corners.try_reserve(n)?;
            for _ in 0..n {
                let i = values.uint()?;
                if i >= vertices.len() {
                    return Err(Error::BAD_FILE);
                }
                corners.push(Corner::new(i))
            }
            faces.push(corners)
        }
        values.end()?;
        if let Some(record) = r.child(records, "MeshNormals")? {
            let mut nums = record.numbers();
            let n = nums.count(3)?;
            let mut normals = vec![];
            normals.try_reserve(n)?;
            for _ in 0..n {
                normals.push(nums.vector()?)
            }
            if nums.uint()? != count {
                return Err(Error::BAD_FILE);
            }
            for face in &mut faces {
                if nums.uint()? != face.len() {
                    return Err(Error::BAD_FILE);
                }
                for corner in face {
                    corner.normal = Some(*normals.get(nums.uint()?).ok_or(Error::BAD_FILE)?)
                }
            }
            nums.end()?;
        }
        if let Some(record) = r.child(records, "MeshTextureCoords")? {
            let mut nums = record.numbers();
            let n = nums.count(2)?;
            if n != vertices.len() {
                return Err(Error::BAD_FILE);
            }
            let mut coords = Vec::new();
            coords.try_reserve(n)?;
            for _ in 0..n {
                coords.push(nums.vector()?)
            }
            nums.end()?;
            for corner in faces.iter_mut().flatten() {
                corner.uv = coords[corner.vertex]
            }
        }
        let mut groups = vec![Appearance::default(); count];
        if let Some(record) = r.child(records, "MeshMaterialList")? {
            let mut nums = record.numbers();
            let n = nums.uint()?;
            let table = record
                .children(records, "Material")
                .map(|id| materials.get(&id).ok_or(Error::BAD_FILE))
                .collect::<Result<Vec<_>>>()?;
            if n != table.len() || nums.uint()? != count {
                return Err(Error::BAD_FILE);
            }
            for app in &mut groups {
                *app = (*table.get(nums.uint()?).ok_or(Error::BAD_FILE)?).clone()
            }
            nums.end()?;
        }
        let mesh = self.create_mesh()?;
        mesh.set_name(&r.name)?;
        mesh.add_vertices(&vertices)?;
        for (face, app) in faces.into_iter().zip(groups) {
            mesh.add_face(&face, app)?;
        }
        Ok(mesh)
    }
}
fn read_keys(animation: &Animation, record: &Record) -> Result<()> {
    let mut values = record.numbers();
    let kind = values.uint()?;
    let n = values.count(5)?;
    for _ in 0..n {
        let time = values.uint()? as f32;
        let value = match (kind, values.uint()?) {
            (0, 4) => KeyValue::Rotation(Quaternion {
                s: values.float()?,
                v: values.vector()?,
            }),
            (1, 3) => KeyValue::Scale(values.vector()?),
            (2, 3) => KeyValue::Position(values.vector()?),
            _ => return Err(Error::BAD_FILE),
        };
        animation.add_key(time, value)?;
    }
    values.end()
}
