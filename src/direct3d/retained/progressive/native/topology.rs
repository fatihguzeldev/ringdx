//! One-ring topology for the SDK's progressive mesh records. The bit layout,
//! orientation and attribute prediction are described in Hugues Hoppe's
//! Vsplit and AWMesh (https://github.com/hhoppe/Mesh-processing-library/tree/main/libHh).
use super::*;
use std::collections::HashMap;

#[derive(Clone, Copy)]
pub(super) struct Face {
    pub indices: [usize; 3],
    pub material: usize,
}
type Side = (usize, usize);

pub(super) struct Topology {
    faces: Vec<Face>,
    wedges: Vec<Corner>,
    positions: Vec<Vec3>,
    edges: HashMap<(usize, usize), Side>,
    incident: Vec<Vec<Side>>,
    remaining: Vec<usize>,
}

impl Topology {
    pub fn new(
        faces: Vec<Face>,
        wedges: Vec<Corner>,
        positions: Vec<Vec3>,
        remaining: Vec<usize>,
    ) -> Result<Self> {
        let mut t = Self {
            faces,
            wedges,
            edges: HashMap::new(),
            incident: vec![vec![]; positions.len()],
            positions,
            remaining,
        };
        for i in 0..t.faces.len() {
            t.insert(i)?;
        }
        Ok(t)
    }
    fn insert(&mut self, i: usize) -> Result<()> {
        let f = self.faces[i];
        let count = self.remaining.get_mut(f.material).ok_or(BAD)?;
        *count = count.checked_sub(1).ok_or(BAD)?;
        for j in 0..3 {
            let a = self.wedges[f.indices[j]].vertex;
            let b = self.wedges[f.indices[(j + 1) % 3]].vertex;
            if a == b || self.edges.insert((a, b), (i, j)).is_some() {
                return Err(BAD);
            }
            self.incident[a].push((i, j));
        }
        Ok(())
    }
    fn wedge(&self, (i, j): Side, d: usize) -> usize {
        self.faces[i].indices[(j + d) % 3]
    }
    fn vertex(&self, side: Side, d: usize) -> usize {
        self.wedges[self.wedge(side, d)].vertex
    }
    fn clockwise(&self, side: Side) -> Option<Side> {
        self.edges
            .get(&(self.vertex(side, 1), self.vertex(side, 0)))
            .map(|&(i, j)| (i, (j + 1) % 3))
    }
    fn opposite(&self, side: Side) -> Option<Side> {
        self.edges
            .get(&(self.vertex(side, 0), self.vertex(side, 2)))
            .copied()
    }

    // Split the clockwise fan off the surviving vertex. A seam between
    // moved and stationary faces duplicates its wedge, not its attributes.
    fn move_fan(&mut self, s: usize, t: usize, moved: &[Side]) -> Result<Vec<(Side, Corner)>> {
        let mut fixed = std::mem::take(&mut self.incident[s]);
        let mut previous = Vec::new();
        let mut stationary = BTreeSet::new();
        let moving: BTreeSet<_> = moved.iter().copied().collect();
        fixed.retain(|&side| {
            let w = self.wedge(side, 0);
            previous.push((side, self.wedges[w]));
            if moving.contains(&side) {
                false
            } else {
                stationary.insert(w);
                true
            }
        });
        self.incident[s] = fixed;
        self.incident.push(moved.to_vec());
        let mut remap = BTreeMap::new();
        for &(face, index) in moved {
            let side = (face, index);
            let left = self.vertex(side, 2);
            let right = self.vertex(side, 1);
            let a = self.edges.remove(&(left, s)).ok_or(BAD)?;
            let b = self.edges.remove(&(s, right)).ok_or(BAD)?;
            self.edges.insert((left, t), a);
            self.edges.insert((t, right), b);
            let old = self.wedge(side, 0);
            let new = *remap.entry(old).or_insert_with(|| {
                let w = if stationary.contains(&old) {
                    self.wedges.push(self.wedges[old]);
                    self.wedges.len() - 1
                } else {
                    old
                };
                self.wedges[w].vertex = t;
                w
            });
            self.faces[face].indices[index] = new;
        }
        Ok(previous)
    }

    fn new_wedge(&mut self, vertex: usize) -> usize {
        self.wedges.push(Corner::new(vertex));
        self.wedges.len() - 1
    }
    // Bits 0 and 1 share an adjacent external wedge. Bit 2 joins the two
    // internal wedges at this endpoint, even across a material boundary.
    fn endpoint(
        &mut self,
        v: usize,
        sides: [Option<Side>; 2],
        mask: usize,
        two: bool,
    ) -> Result<[usize; 2]> {
        let mut pair = [None; 2];
        if !two && mask & 6 != 2 {
            return Err(BAD);
        }
        for i in 0..1 + usize::from(two) {
            if mask & (1 << i) != 0 {
                pair[i] = Some(self.wedge(sides[i].ok_or(BAD)?, 0));
            }
        }
        if mask & 4 != 0 {
            if matches!(pair,[Some(a),Some(b)] if a!=b) {
                return Err(BAD);
            }
            let w = pair[0].or(pair[1]).unwrap_or_else(|| self.new_wedge(v));
            return Ok([w, w]);
        }
        let a = pair[0].unwrap_or_else(|| self.new_wedge(v));
        let b = if two {
            pair[1].unwrap_or_else(|| self.new_wedge(v))
        } else {
            a
        };
        if two && a == b {
            return Err(BAD);
        }
        Ok([a, b])
    }

    pub fn split(&mut self, data: &mut Input<'_>, budget: &mut usize) -> Result<Step> {
        let face = data.index()?;
        let offset = data.short()?;
        let code = data.short()?;
        let start = (face, code & 3);
        let mode = (code >> 2) & 3;
        if face >= self.faces.len() || start.1 == 3 || mode == 3 || offset > 32767 {
            return Err(BAD);
        }
        let t = self.positions.len();
        let s = self.vertex(start, 0);
        *budget = budget.checked_sub(self.incident[s].len()).ok_or(BAD)?;
        let two = offset > 1;
        let mut moved = Vec::new();
        let mut inside = [None; 2];
        let mut outside = [None; 2];
        if offset == 0 {
            if self.clockwise(start).is_some() {
                return Err(BAD);
            }
            outside[0] = Some(start);
        } else {
            inside[0] = Some(start);
            outside[0] = self.opposite(start);
            let mut next = Some(start);
            while !two || moved.len() < offset - 1 {
                let Some(side) = next else { break };
                if !moved.is_empty() && (side == start || Some(side) == outside[0]) {
                    return Err(BAD);
                }
                moved.push(side);
                next = self.clockwise(side);
            }
            if two {
                if moved.len() != offset - 1 {
                    return Err(BAD);
                }
                inside[1] = moved.last().copied();
                outside[1] = next;
            }
        }
        let overrides = if code & 0xc000 != 0 {
            [data.short()?, data.short()?]
        } else {
            [0; 2]
        };
        let old = self.positions[s];
        let large: Vec3 = data.floats()?;
        let small: Vec3 = data.floats()?;
        let shift = |a: Vec3, b: Vec3| std::array::from_fn(|i| a[i] + b[i]);
        let near = shift(old, small);
        let [kept, position] = match mode {
            0 => [shift(old, large), near],
            1 => [sub(near, large), shift(near, large)],
            _ => [near, shift(old, large)],
        };
        if !kept.into_iter().chain(position).all(f32::is_finite) {
            return Err(BAD);
        }
        self.positions[s] = kept;
        self.positions.push(position);
        let previous = self.move_fan(s, t, &moved)?;
        let a = (code >> 4) & 7;
        let b = (code >> 7) & 7;
        let source = self.endpoint(s, outside, a, two)?;
        let target = self.endpoint(t, inside, b, two)?;
        let backup = [self.wedges[source[1]], self.wedges[target[1]]];
        self.attributes(
            data,
            [source[0], target[0]],
            [self.wedges[source[0]], self.wedges[target[0]]],
            mode,
            [a & 1 != 0, b & 1 != 0],
            [true, true],
        )?;
        if two {
            self.attributes(
                data,
                [source[1], target[1]],
                backup,
                mode,
                [a & 2 != 0, b & 2 != 0],
                [a & 4 == 0, b & 4 == 0],
            )?;
        }
        let mut added = Vec::new();
        for i in 0..1 + usize::from(two) {
            let pick = if mode == 0 {
                outside[i].or(inside[i])
            } else {
                inside[i].or(outside[i])
            }
            .ok_or(BAD)?;
            let material = if code & (1 << (14 + i)) != 0 {
                overrides[i]
            } else {
                self.faces[pick.0].material
            };
            let left = inside[i].map(|side| self.wedge(side, 2 - i));
            let right = outside[i].map(|side| self.wedge(side, 1 + i));
            let w = match (code >> (10 + 2 * i)) & 3 {
                0 => left.ok_or(BAD)?,
                1 => right.ok_or(BAD)?,
                2 => {
                    let v = self.wedges[left.or(right).ok_or(BAD)?].vertex;
                    let w = self.new_wedge(v);
                    self.wedges[w] = read_delta(data, v)?;
                    w
                }
                _ => return Err(BAD),
            };
            let indices = if i == 0 {
                [source[i], target[i], w]
            } else {
                [source[i], w, target[i]]
            };
            self.faces.push(Face { indices, material });
            self.insert(self.faces.len() - 1)?;
            added.push((indices.map(|w| self.wedges[w]), material));
        }
        let corners = previous
            .into_iter()
            .map(|(side, old)| (side.0, [old, self.wedges[self.wedge(side, 0)]]))
            .collect();
        Ok(Step {
            from: s,
            position,
            added,
            fan: Fan {
                positions: [old, kept],
                corners,
            },
        })
    }

    fn attributes(
        &mut self,
        data: &mut Input<'_>,
        pair: [usize; 2],
        previous: [Corner; 2],
        mode: usize,
        shared: [bool; 2],
        update: [bool; 2],
    ) -> Result<()> {
        if !shared[0] && !shared[1] {
            for i in [1, 0] {
                if update[i] {
                    self.wedges[pair[i]] = read_delta(data, self.wedges[pair[i]].vertex)?;
                }
            }
            return Ok(());
        }
        let from = usize::from(if mode == 0 { shared[1] } else { !shared[0] });
        let base = previous[from];
        let normal = base.normal.ok_or(BAD)?;
        let changes = [mode != 2 && update[0], mode != 0 && update[1]];
        let (dn, uv) = if changes[0] || changes[1] {
            (data.floats::<3>()?, data.floats::<2>()?)
        } else {
            ([0.; 3], [0.; 2])
        };
        for i in 0..2 {
            if !update[i] {
                continue;
            }
            let w = &mut self.wedges[pair[i]];
            if !changes[i] {
                if !shared[i] {
                    w.normal = base.normal;
                    w.uv = base.uv;
                }
                continue;
            }
            let reflected = i == 0 && mode == 1;
            let k = if reflected {
                1. + 2. * dot(dn, normal)
            } else {
                1.
            };
            let sign = if reflected { -1. } else { 1. };
            w.normal = Some(std::array::from_fn(|j| k * normal[j] + sign * dn[j]));
            w.uv = std::array::from_fn(|j| base.uv[j] + sign * uv[j]);
        }
        Ok(())
    }

    pub fn check(&self, wedges: usize, bounds: Bounds) -> Result<()> {
        if self.wedges.len() != wedges || self.remaining.iter().any(|&n| n != 0) {
            return Err(BAD);
        }
        for &p in &self.positions {
            for (i, value) in p.into_iter().enumerate() {
                let tolerance = 1e-5 * (1. + bounds.min[i].abs().max(bounds.max[i].abs()));
                if value < bounds.min[i] - tolerance || value > bounds.max[i] + tolerance {
                    return Err(BAD);
                }
            }
        }
        Ok(())
    }
}
fn read_delta(data: &mut Input<'_>, vertex: usize) -> Result<Corner> {
    Ok(Corner {
        vertex,
        normal: Some(data.floats()?),
        uv: data.floats()?,
    })
}
