use super::transform::{IDENTITY, Light, Material, Matrix, Viewport};
use super::{Direct3dError as E, Result};
use crate::directdraw::Surface;
use crate::graphics::{
    BlendFactor, Compare, Cull, DrawState, DrawTopology, StencilOp, StencilState,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockKind {
    All,
    Pixel,
    Vertex,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Key {
    Render(u32),
    Stage(usize, u32),
    Texture(usize),
    Matrix(u32),
    Viewport,
    Material,
    Light(u32),
    LightEnabled(u32),
    Plane(usize),
}
impl Key {
    pub fn included(self, kind: BlockKind) -> bool {
        if kind == BlockKind::All {
            return true;
        }
        let vertex = match self {
            Self::Render(s) => matches!(s,9|22|28|29|34|48|136|137|139..=143|145..=148|151|152),
            Self::Stage(_, s) => matches!(s, 11 | 24),
            Self::Texture(_) => false,
            _ => true,
        };
        if matches!(self, Self::Render(28 | 34)) {
            return true;
        }
        vertex == (kind == BlockKind::Vertex)
    }
}

#[derive(Clone)]
pub(super) struct Values {
    pub render: [u32; 153],
    pub stages: [[u32; 25]; 8],
    pub textures: [Option<Surface>; 8],
    pub world: [Matrix; 6],
    pub matrix_handles: [Option<u32>; 3],
    pub view: Matrix,
    pub projection: Matrix,
    pub texture_transform: [Matrix; 8],
    pub viewport: Viewport,
    pub material: Material,
    pub material_handle: u32,
    pub lights: BTreeMap<u32, Light>,
    pub enabled: BTreeSet<u32>,
    pub planes: [[f32; 4]; 6],
}
impl Values {
    pub fn new(viewport: Viewport, depth: bool) -> Self {
        let mut render = [0; 153];
        for (key, value) in [
            (3, 1),
            (4, 1),
            (7, depth as u32),
            (8, 3),
            (9, 2),
            (12, 13),
            (13, u32::MAX),
            (14, 1),
            (16, 1),
            (17, 1),
            (18, 1),
            (19, 2),
            (20, 1),
            (21, 2),
            (22, 3),
            (23, 4),
            (25, 8),
            (37, 1f32.to_bits()),
            (38, 1f32.to_bits()),
            (44, 1),
            (45, 1),
            (49, 1),
            (53, 1),
            (54, 1),
            (55, 1),
            (56, 8),
            (58, u32::MAX),
            (59, u32::MAX),
            (60, u32::MAX),
            (136, 1),
            (137, 1),
            (141, 1),
            (142, 1),
            (145, 1),
            (146, 2),
        ] {
            render[key] = value
        }
        let stages = std::array::from_fn(|stage| {
            let mut v = [0; 25];
            for (k, x) in [
                (1, if stage == 0 { 4 } else { 1 }),
                (2, 2),
                (3, 1),
                (4, if stage == 0 { 2 } else { 1 }),
                (5, 2),
                (6, 1),
                (11, stage as u32),
                (12, 1),
                (13, 1),
                (14, 1),
                (16, 1),
                (17, 1),
                (18, 1),
                (21, 1),
            ] {
                v[k] = x
            }
            v
        });
        Self {
            render,
            stages,
            textures: Default::default(),
            world: [IDENTITY; 6],
            matrix_handles: [None; 3],
            view: IDENTITY,
            projection: IDENTITY,
            texture_transform: [IDENTITY; 8],
            viewport,
            material: Material::default(),
            material_handle: 0,
            lights: Default::default(),
            enabled: Default::default(),
            planes: [[0.; 4]; 6],
        }
    }
    pub fn matrix(&mut self, slot: u32) -> Result<&mut Matrix> {
        match slot {
            1 => Ok(&mut self.world[0]),
            2 => Ok(&mut self.view),
            3 => Ok(&mut self.projection),
            4..=6 => Ok(&mut self.world[(slot - 3) as usize]),
            16..=23 => Ok(&mut self.texture_transform[(slot - 16) as usize]),
            _ => Err(E::INVALID_MATRIX),
        }
    }
    pub fn get_matrix(&self, slot: u32) -> Result<Matrix> {
        match slot {
            1 => Ok(self.world[0]),
            2 => Ok(self.view),
            3 => Ok(self.projection),
            4..=6 => Ok(self.world[(slot - 3) as usize]),
            16..=23 => Ok(self.texture_transform[(slot - 16) as usize]),
            _ => Err(E::INVALID_MATRIX),
        }
    }
    pub fn keys(&self) -> impl Iterator<Item = Key> + '_ {
        (1..=152)
            .map(Key::Render)
            .chain((0..8).flat_map(|n| (1..=24).map(move |k| Key::Stage(n, k))))
            .chain((0..8).map(Key::Texture))
            .chain((1..=6).chain(16..=23).map(Key::Matrix))
            .chain([Key::Viewport, Key::Material])
            .chain(
                self.lights
                    .keys()
                    .flat_map(|&l| [Key::Light(l), Key::LightEnabled(l)]),
            )
            .chain((0..6).map(Key::Plane))
    }
    pub fn copy_key(&mut self, from: &Self, key: Key) {
        match key {
            Key::Render(s) => self.render[s as usize] = from.render[s as usize],
            Key::Stage(n, s) => self.stages[n][s as usize] = from.stages[n][s as usize],
            Key::Texture(n) => self.textures[n] = from.textures[n].clone(),
            Key::Matrix(s) => {
                *self.matrix(s).unwrap() = from.get_matrix(s).unwrap();
                if (1..=3).contains(&s) {
                    self.matrix_handles[s as usize - 1] = from.matrix_handles[s as usize - 1];
                }
            }
            Key::Viewport => self.viewport = from.viewport,
            Key::Material => {
                self.material = from.material;
                self.material_handle = from.material_handle;
            }
            Key::Light(n) => {
                if let Some(&v) = from.lights.get(&n) {
                    self.lights.insert(n, v);
                } else {
                    self.lights.remove(&n);
                }
            }
            Key::LightEnabled(n) => {
                if from.enabled.contains(&n) {
                    self.enabled.insert(n);
                } else {
                    self.enabled.remove(&n);
                }
            }
            Key::Plane(n) => self.planes[n] = from.planes[n],
        }
    }
    pub fn pipeline(&self, topology: DrawTopology) -> Result<DrawState> {
        let r = &self.render;
        if r[8] != 3
            || r[9] == 3
            || (r[28] != 0 && r[35] != 0)
            || r[2] != 0
            || r[11] != 0
            || r[12] != 13
            || r[13] != u32::MAX
            || r[33] != 0
            || r[39] != 0
            || r[40] != 0
            || r[47] != 0
            || (topology == DrawTopology::LineList && (r[10] != 0 || r[16] == 0))
        {
            return Err(E::UNSUPPORTED);
        }
        Ok(DrawState {
            topology,
            depth_test: if r[7] != 0 {
                compare(r[23])?
            } else {
                Compare::Always
            },
            depth_write: r[7] != 0 && r[14] != 0,
            cull: match r[22] {
                1 => Cull::None,
                2 => Cull::Clockwise,
                3 => Cull::CounterClockwise,
                _ => return Err(E::INVALID_PARAMETERS),
            },
            alpha_test: if r[15] != 0 {
                compare(r[25])?
            } else {
                Compare::Always
            },
            alpha_ref: r[24] as u8,
            specular_add: r[29] != 0,
            stencil: if r[52] == 0 {
                None
            } else {
                Some(StencilState {
                    test: compare(r[56])?,
                    fail: stencil(r[53])?,
                    depth_fail: stencil(r[54])?,
                    pass: stencil(r[55])?,
                    read_mask: r[58] as u8,
                    write_mask: r[59] as u8,
                })
            },
            blend: if r[27] == 0 {
                None
            } else {
                Some(match r[19] {
                    12 => (BlendFactor::SrcAlpha, BlendFactor::InvSrcAlpha),
                    13 => (BlendFactor::InvSrcAlpha, BlendFactor::SrcAlpha),
                    _ => (blend(r[19])?, blend(r[20])?),
                })
            },
        })
    }
}
pub(super) fn compare(v: u32) -> Result<Compare> {
    use Compare::*;
    [
        Never,
        Less,
        Equal,
        LessEqual,
        Greater,
        NotEqual,
        GreaterEqual,
        Always,
    ]
    .get(v.wrapping_sub(1) as usize)
    .copied()
    .ok_or(E::INVALID_PARAMETERS)
}
fn blend(v: u32) -> Result<BlendFactor> {
    use BlendFactor::*;
    [
        Zero,
        One,
        SrcColor,
        InvSrcColor,
        SrcAlpha,
        InvSrcAlpha,
        DstAlpha,
        InvDstAlpha,
        DstColor,
        InvDstColor,
        SrcAlphaSat,
    ]
    .get(v.wrapping_sub(1) as usize)
    .copied()
    .ok_or(E::INVALID_PARAMETERS)
}
pub(super) struct Block {
    pub keys: BTreeSet<Key>,
    pub values: Values,
}
impl Block {
    pub fn capture(values: &Values, keys: BTreeSet<Key>) -> Self {
        // Only values selected by the mask own object references in the retained block.
        let mut copy = Values::new(values.viewport, false);
        for &k in &keys {
            copy.copy_key(values, k)
        }
        Self { keys, values: copy }
    }
}

fn stencil(v: u32) -> Result<StencilOp> {
    use StencilOp::*;
    [
        Keep,
        Zero,
        Replace,
        IncrementClamp,
        DecrementClamp,
        Invert,
        IncrementWrap,
        DecrementWrap,
    ]
    .get(v.wrapping_sub(1) as usize)
    .copied()
    .ok_or(E::INVALID_PARAMETERS)
}
