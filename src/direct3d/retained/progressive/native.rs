//! Direct3DRM's pmxtox payload, as stored by the DirectX 6.1 SDK in
//! d3drm/media/pm_*.x. This predates the D3DX PMInfo template.
//! https://github.com/NickCis/directx-6-1-sdk-samples/tree/fcd9eac7bb7d85a331dabd4521d67891692b2255/d3drm/media
use super::*;
use crate::direct3d::Material as MaterialValue;
#[cfg(test)]
mod tests;
mod topology;
use topology::{Face, Topology};

const BAD: Error = Error::BAD_PM_DATA;
struct Input<'a>(&'a [u8]);
impl<'a> Input<'a> {
    fn take<const N: usize>(&mut self) -> Result<[u8; N]> {
        let (value, rest) = self.0.split_first_chunk().ok_or(BAD)?;
        self.0 = rest;
        Ok(*value)
    }
    fn short(&mut self) -> Result<usize> {
        Ok(u16::from_le_bytes(self.take()?) as usize)
    }
    fn index(&mut self) -> Result<usize> {
        Ok(u32::from_le_bytes(self.take()?) as usize)
    }
    fn float(&mut self) -> Result<f32> {
        let v = f32::from_le_bytes(self.take()?);
        v.is_finite().then_some(v).ok_or(BAD)
    }
    fn floats<const N: usize>(&mut self) -> Result<[f32; N]> {
        let mut values = [0.; N];
        for v in &mut values {
            *v = self.float()?
        }
        Ok(values)
    }
    fn name(&mut self) -> Result<&'a str> {
        let n = self.0.iter().position(|&v| v == 0).ok_or(BAD)?;
        let s = std::str::from_utf8(&self.0[..n]).map_err(|_| BAD)?;
        self.0 = &self.0[n + 1..];
        Ok(s)
    }
}

struct Surface<'a> {
    value: MaterialValue,
    texture: &'a str,
}
struct Step {
    from: usize,
    position: Vec3,
    fan: Fan,
    added: Vec<([Corner; 3], usize)>,
}
struct Model<'a> {
    header: ProgressiveHeader,
    materials: Vec<Surface<'a>>,
    positions: Vec<Vec3>,
    base: Vec<([Corner; 3], usize)>,
    steps: Vec<Step>,
}

fn decode(bytes: &[u8]) -> Result<Model<'_>> {
    let mut input = Input(bytes);
    let vertices = input.index()?;
    let wedges = input.index()?;
    let faces = input.index()?;
    let materials = input.index()?;
    let _textures = input.index()?;
    let _max_offset = input.index()?;
    let flags = input.index()?;
    let bounds = Bounds {
        min: input.floats()?,
        max: input.floats()?,
    };
    // SDK files have normals and UVs on each wedge. Bound all allocations
    // by the wire bytes before reserving space, including the split tail.
    if vertices < 3
        || vertices > bytes.len() / 12
        || wedges < vertices
        || wedges > bytes.len() / 20
        || faces == 0
        || faces > bytes.len() / 14
        || materials == 0
        || materials > 65536
        || flags != 4
        || input.take::<20>()? != [0; 20]
        || (0..3).any(|i| bounds.min[i] > bounds.max[i])
    {
        return Err(BAD);
    }
    // The SDK encodes two samples per material for both the face and
    // wedge count curves. Check their domains against the base and totals.
    let mut min = 0;
    let mut ranges = Vec::new();
    for total in [faces, wedges] {
        if input.short()? != 2 {
            return Err(BAD);
        }
        let mut sum = 0usize;
        for _ in 0..materials {
            let count = input.index()?;
            sum = sum.checked_add(count).ok_or(BAD)?;
            let low = input.index()?;
            let first = input.float()?;
            let high = input.index()?;
            let last = input.float()?;
            if min == 0 {
                min = low;
            }
            if low != min || high != vertices || low > high || first < 0. || last < 0. {
                return Err(BAD);
            }
            if total == faces && ranges.len() < materials {
                ranges.push(count);
            }
        }
        if sum != total {
            return Err(BAD);
        }
    }
    if input.take::<8>()? != [0; 8] || input.index()? != min || min < 3 {
        return Err(BAD);
    }
    let base_wedges = input.index()?;
    let base_faces = input.index()?;
    if input.index()? != materials
        || input.take::<16>()? != [0; 16]
        || base_wedges > wedges
        || base_wedges < min
        || base_faces == 0
        || base_faces > faces
        || !(vertices - min..=2 * (vertices - min)).contains(&(faces - base_faces))
    {
        return Err(BAD);
    }
    let mut surfaces = Vec::new();
    for _ in 0..materials {
        let diffuse = input.floats()?;
        let value = MaterialValue {
            diffuse,
            ambient: diffuse,
            power: input.float()?,
            specular: input.floats()?,
            emissive: input.floats()?,
        };
        value.validate().map_err(|_| BAD)?;
        surfaces.push(Surface {
            value,
            texture: input.name()?,
        });
    }
    if base_faces * 14 + base_wedges * 24 + min * 12 + (vertices - min) * 32 > input.0.len() {
        return Err(BAD);
    }
    let mut triangles = Vec::new();
    triangles.try_reserve(base_faces)?;
    for _ in 0..base_faces {
        let material = input.short()?;
        let indices = [input.index()?, input.index()?, input.index()?];
        if material >= materials || indices.iter().any(|i| *i >= base_wedges) {
            return Err(BAD);
        }
        triangles.push(Face { indices, material });
    }
    let mut corners = Vec::new();
    corners.try_reserve(base_wedges)?;
    for _ in 0..base_wedges {
        let vertex = input.index()?;
        if vertex >= min {
            return Err(BAD);
        }
        corners.push(Corner {
            vertex,
            normal: Some(input.floats()?),
            uv: input.floats()?,
        });
    }
    let mut positions = Vec::new();
    positions.try_reserve(min)?;
    for _ in 0..min {
        positions.push(input.floats()?);
    }
    let mut header = ProgressiveHeader {
        total_bytes: bytes.len() as u32,
        base_bytes: (bytes.len() - input.0.len()) as u32,
        vertices: vertices as u32,
        faces: faces as u32,
        bounds,
    };
    let base = triangles
        .iter()
        .map(|f| (f.indices.map(|i| corners[i]), f.material))
        .collect();
    let mut mesh = Topology::new(triangles, corners, positions.clone(), ranges)?;
    // Coarser approximations may project outside the final AABB. The owner
    // uses an envelope of all levels, while the wire bounds describe full detail.
    for &p in &positions {
        header.bounds.extend(p);
    }
    let mut steps = Vec::new();
    steps.try_reserve(vertices - min)?;
    let mut budget = bytes.len();
    while steps.len() < vertices - min {
        let step = mesh.split(&mut input, &mut budget)?;
        header.bounds.extend(step.position);
        header.bounds.extend(step.fan.positions[1]);
        steps.push(step);
    }
    if !input.0.is_empty() {
        return Err(BAD);
    }
    mesh.check(wedges, bounds)?;
    Ok(Model {
        header,
        materials: surfaces,
        positions,
        base,
        steps,
    })
}

impl ProgressiveMesh {
    /// Load either a native pmxtox stream or a .x containing one inline object.
    pub fn load_x(&self, bytes: &[u8], files: &mut impl xfile::Files) -> Result<()> {
        self.load_x_registered(bytes, files, |_| Ok(()))
    }
    pub fn load_x_registered(
        &self,
        bytes: &[u8],
        files: &mut impl xfile::Files,
        started: impl FnOnce(LoadGeneration) -> Result<()>,
    ) -> Result<()> {
        if bytes.len() > xfile::MAX_BYTES {
            return Err(BAD);
        }
        let data;
        let payload = if bytes.starts_with(b"xof ") {
            data = xfile::pm_payload(bytes, xfile::Selection::All)?;
            &data[..]
        } else {
            bytes
        };
        let model = decode(payload)?;
        model.header.validate()?;
        let generation = self.begin_native_load(|| {})?;
        self.describe(generation, model.header)?;
        let result = started(generation)
            .and_then(|_| self.publish(generation, model, files))
            .and_then(|splits| self.finish(generation, splits));
        if let Err(e) = result {
            self.fail_load(generation, e);
        }
        result
    }
    pub(in crate::direct3d::retained) fn stream_base(
        &self,
        generation: LoadGeneration,
        payload: &[u8],
        files: &mut impl xfile::Files,
    ) -> Result<Vec<Refinement>> {
        self.check_generation(generation)?;
        let model = decode(payload)?;
        self.describe(generation, model.header)?;
        self.publish(generation, model, files)
    }
    fn publish(
        &self,
        generation: LoadGeneration,
        model: Model<'_>,
        files: &mut impl xfile::Files,
    ) -> Result<Vec<Refinement>> {
        self.header(generation)?;
        let factory = self.factory();
        let mut appearances = Vec::new();
        let mut textures = BTreeMap::<&str, Texture>::new();
        for material in model.materials {
            let texture = if material.texture.is_empty() {
                None
            } else if let Some(t) = textures.get(material.texture) {
                Some(t.clone())
            } else {
                let pixels = files.texture(material.texture)?;
                self.header(generation)?;
                let t = factory.create_texture(pixels)?;
                t.set_name(material.texture)?;
                textures.insert(material.texture, t.clone());
                Some(t)
            };
            appearances.push(Appearance {
                material: Some(factory.create_material(material.value)?),
                texture,
            });
        }
        let base = factory.create_mesh()?;
        base.add_vertices(&model.positions).map_err(pm_error)?;
        for (corners, material) in model.base {
            base.add_face(&corners, appearances[material].clone())
                .map_err(pm_error)?;
        }
        self.commit_base(generation, &base)?;
        self.header(generation)?;
        let splits = model
            .steps
            .into_iter()
            .map(|step| {
                let added = step
                    .added
                    .into_iter()
                    .map(|(corners, mat)| (corners, appearances[mat].clone()))
                    .collect();
                Refinement {
                    split: VertexSplit {
                        from: step.from,
                        position: step.position,
                        redirect: vec![],
                        added,
                    },
                    fan: Some(step.fan),
                }
            })
            .collect();
        Ok(splits)
    }
}
