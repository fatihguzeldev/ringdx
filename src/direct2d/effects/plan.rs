//! Forward image bounds and backward required rectangles. The latter include
//! each filter's sampling halo, before allocating any temporary texture.
use super::super::{
    color::{ColorCache, Conversion},
    target::{empty, intersection},
};
use super::*;
use crate::graphics::overlay::{Curve, Filter};

pub(super) const UNBOUNDED: Rect = [-1e9, -1e9, 1e9, 1e9];
pub(super) fn union(a: Rect, b: Rect) -> Rect {
    if empty(a) {
        return b;
    }
    if empty(b) {
        return a;
    }
    [
        a[0].min(b[0]),
        a[1].min(b[1]),
        a[2].max(b[2]),
        a[3].max(b[3]),
    ]
}

pub(super) fn expand([l, t, r, b]: Rect, [x, y]: Point) -> Rect {
    [l - x, t - y, r + x, b + y]
}

pub(super) fn pixels([l, t, r, b]: Rect) -> Rect {
    [l.floor(), t.floor(), r.ceil(), b.ceil()]
}

impl Link {
    pub fn bounds(&self, areas: &HashMap<Id, Area>) -> Rect {
        match self {
            Self::Node(id) => areas[id].bounds,
            Self::Bitmap(b) => {
                let [w, h] = b.size();
                [0., 0., w, h]
            }
        }
    }
}

pub(super) struct Area {
    pub bounds: Rect,
    pub request: Rect,
    pub users: usize,
}

impl Graph {
    pub(super) fn areas(&self, order: &[Id]) -> Result<HashMap<Id, Area>> {
        let nodes = self.nodes.borrow();
        let mut areas = HashMap::new();
        for &id in order {
            let node = &nodes[&id];
            let inputs = node
                .inputs
                .iter()
                .flatten()
                .map(|input| input.bounds(&areas));
            let bounds = node.bounds(inputs)?;
            if !bounds.iter().all(|v| v.is_finite()) {
                return Err(Error::INVALID_ARGUMENT);
            }
            for child in node.links() {
                areas.get_mut(&child).unwrap().users += 1;
            }
            areas.insert(
                id,
                Area {
                    bounds,
                    request: [0.; 4],
                    users: 0,
                },
            );
        }
        Ok(areas)
    }

    pub(super) fn request(&self, order: &[Id], areas: &mut HashMap<Id, Area>, rect: Rect) {
        let nodes = self.nodes.borrow();
        let root = areas.get_mut(order.last().unwrap()).unwrap();
        root.request = intersection(root.bounds, rect);
        for &id in order.iter().rev() {
            let node = &nodes[&id];
            let area = areas.get_mut(&id).unwrap();
            if empty(area.request) {
                continue;
            }
            area.request = pixels(area.request);
            let request = node.required(area.request);
            for child in node.links() {
                let a = areas.get_mut(&child).unwrap();
                a.request = union(a.request, intersection(a.bounds, request));
            }
        }
    }
}

impl Node {
    fn value(&self, i: usize) -> &Value {
        &self.properties[i].value
    }
    fn f(&self, i: usize) -> f32 {
        match self.value(i) {
            Value::Float(f) => *f,
            _ => unreachable!(),
        }
    }
    fn v(&self, i: usize) -> Point {
        match self.value(i) {
            Value::Vector(p) => *p,
            _ => unreachable!(),
        }
    }
    fn color(&self, i: usize) -> Rect {
        match self.value(i) {
            Value::Color(c) => *c,
            _ => unreachable!(),
        }
    }
    fn num(&self, i: usize) -> u32 {
        match self.value(i) {
            Value::Enum(x) | Value::Uint(x) => *x,
            _ => unreachable!(),
        }
    }
    fn boolean(&self, i: usize) -> bool {
        matches!(self.value(i), Value::Bool(true))
    }
    fn blob(&self, i: usize) -> Rc<[f32]> {
        match self.value(i) {
            Value::Blob(b) => b.clone(),
            _ => unreachable!(),
        }
    }
    fn context(&self, i: usize) -> Option<ColorContext> {
        match self.value(i) {
            Value::ColorContext(c) => c.clone(),
            _ => unreachable!(),
        }
    }
    fn affine(&self) -> Matrix {
        if let Value::Matrix(m) = self.value(2) {
            return *m;
        }
        let center = self.v(1);
        Matrix::translation(center.map(|v| -v))
            .then(Matrix::scale(self.v(0)))
            .then(Matrix::translation(center))
    }
    pub fn radius(&self) -> f32 {
        (self.f(0) * 3.).ceil()
    }
    pub fn hard(&self) -> bool {
        self.kind == Kind::GaussianBlur && self.num(2) == 1
    }
    fn kernel_extent(&self) -> Point {
        let scale = self.v(0);
        let offset = self.v(7);
        std::array::from_fn(|i| scale[i] * ((self.num(i + 2) - 1) as f32 * 0.5 + offset[i].abs()))
    }
    pub fn bounds(&self, mut inputs: impl Iterator<Item = Rect>) -> Result<Rect> {
        let first = inputs.next().ok_or(Error::INVALID_GRAPH)?;
        Ok(match self.kind {
            Kind::Border | Kind::Tile => UNBOUNDED,
            Kind::Affine | Kind::Scale => self.affine().bounds(first),
            Kind::Crop => intersection(first, self.color(0)),
            Kind::Composite => inputs.fold(first, |a, b| match self.num(0) {
                2 | 3 => intersection(a, b),
                4 | 7 | 10 => b,
                5 | 6 | 12 => a,
                _ => union(a, b),
            }),
            Kind::Blend | Kind::ArithmeticComposite => inputs.fold(first, union),
            Kind::GaussianBlur | Kind::Shadow if !self.hard() => expand(first, [self.radius(); 2]),
            Kind::ConvolveMatrix => {
                if self.blob(4).len() != (self.num(2) * self.num(3)) as usize || self.f(5) == 0. {
                    return Err(Error::INVALID_GRAPH);
                }
                if self.num(9) == 1 {
                    first
                } else {
                    expand(first, self.kernel_extent())
                }
            }
            _ => first,
        })
    }
    pub fn required(&self, rect: Rect) -> Rect {
        match self.kind {
            Kind::Tile => self.color(0),
            Kind::Border => UNBOUNDED,
            Kind::Affine | Kind::Scale => self
                .affine()
                .inverse()
                .map_or([0.; 4], |m| expand(m.bounds(rect), [2.; 2])),
            Kind::ConvolveMatrix => expand(rect, self.kernel_extent().map(|x| x + 2.)),
            Kind::GaussianBlur | Kind::Shadow => expand(rect, [self.radius(); 2]),
            _ => rect,
        }
    }
    pub fn pointwise(&self) -> bool {
        matches!(
            self.kind,
            Kind::ColorManagement
                | Kind::Opacity
                | Kind::Saturation
                | Kind::ColorMatrix
                | Kind::LinearTransfer
                | Kind::GammaTransfer
                | Kind::TableTransfer
                | Kind::DiscreteTransfer
                | Kind::Premultiply
                | Kind::UnPremultiply
        )
    }
    pub fn filter(&self, cache: &ColorCache, axis: usize) -> Result<Filter> {
        Ok(match self.kind {
            // A lookup owns a 3D texture binding. Leave it out of pointwise
            // fusion so consecutive remaps cannot accidentally share a table.
            Kind::LookupTable3D => {
                let Value::LookupTable3D(Some(table)) = self.value(0) else {
                    return Err(Error::INVALID_GRAPH);
                };
                Filter::LookupTable3D {
                    table: table.1.clone(),
                    premultiplied: self.num(1) == 1,
                }
            }
            Kind::ColorManagement => {
                let conversion = Conversion {
                    source: self.context(0),
                    destination: self.context(2),
                    intents: [self.num(1), self.num(3)],
                    quality: self.num(5),
                };
                Filter::ColorCube {
                    table: cache.lookup(&conversion)?,
                    edge: conversion.size() as u32,
                    premultiplied: self.num(4) == 1,
                }
            }
            Kind::ColorMatrix => {
                let Value::ColorMatrix(rows) = self.value(0) else {
                    unreachable!()
                };
                Filter::ColorMatrix {
                    rows: *rows,
                    premultiplied: self.num(1) == 1,
                    clamp: self.boolean(2),
                }
            }
            Kind::LinearTransfer
            | Kind::GammaTransfer
            | Kind::TableTransfer
            | Kind::DiscreteTransfer => {
                let width = (self.properties.len() - 1) / 4;
                let channels = std::array::from_fn(|i| {
                    let k = i * width;
                    if self.boolean(k + width - 1) {
                        return Curve::Identity;
                    }
                    match self.kind {
                        Kind::LinearTransfer => Curve::Affine {
                            offset: self.f(k),
                            slope: self.f(k + 1),
                        },
                        Kind::GammaTransfer => Curve::Gamma {
                            amplitude: self.f(k),
                            exponent: self.f(k + 1),
                            offset: self.f(k + 2),
                        },
                        _ => Curve::Table {
                            values: self.blob(k),
                            discrete: self.kind == Kind::DiscreteTransfer,
                        },
                    }
                });
                Filter::Transfer {
                    channels: Box::new(channels),
                    clamp: self.boolean(width * 4),
                }
            }
            Kind::Opacity => Filter::Opacity(self.f(0)),
            Kind::Saturation => Filter::Saturation(self.f(0)),
            Kind::Premultiply => Filter::Premultiply,
            Kind::UnPremultiply => Filter::Unpremultiply,
            Kind::Blend => Filter::Blend(self.num(0)),
            Kind::Composite => Filter::Composite(self.num(0)),
            Kind::ArithmeticComposite => Filter::Arithmetic {
                coefficients: self.color(0),
                clamp: self.boolean(1),
            },
            Kind::Border => Filter::Border([self.num(0), self.num(1)]),
            Kind::Tile => Filter::Tile(self.color(0)),
            Kind::Crop => Filter::Crop(self.color(0)),
            Kind::Scale | Kind::Affine => {
                let i = if self.kind == Kind::Scale { 2 } else { 0 };
                Filter::Affine {
                    inverse: self.affine().inverse().ok_or(Error::INVALID_GRAPH)?.0,
                    interpolation: self.num(i),
                    hard_edges: self.num(i + 1) == 1,
                    sharpness: self.f(if i == 0 { 3 } else { 4 }),
                }
            }
            Kind::ConvolveMatrix => Filter::Convolve {
                size: [self.num(2), self.num(3)],
                step: self.v(0),
                offset: self.v(7),
                kernel: self.blob(4),
                divisor: self.f(5),
                bias: self.f(6),
                interpolation: self.num(1),
                preserve_alpha: self.boolean(8),
                hard_edges: self.num(9) == 1,
                clamp: self.boolean(10),
            },
            Kind::GaussianBlur | Kind::Shadow => {
                let mut weights = vec![1.];
                for i in 1..=self.radius() as usize {
                    weights.push((-0.5 * (i as f32 / self.f(0)).powi(2)).exp());
                }
                let total = weights.iter().sum::<f32>() * 2. - 1.;
                weights.iter_mut().for_each(|w| *w /= total);
                Filter::Gaussian {
                    axis,
                    weights: weights.into(),
                    hard_edges: self.hard(),
                    tint: (self.kind == Kind::Shadow && axis == 1).then(|| self.color(1)),
                }
            }
        })
    }
}
