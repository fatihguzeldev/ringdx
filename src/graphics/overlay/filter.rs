//! A filter runs on a clipped image before normal overlay composition. The
//! first stage may resample or combine two inputs. Remaining stages are local
//! to the same pixel and run in order without an intermediate texture.
use super::Image;
use std::rc::Rc;

type Pixel = [f32; 4];
#[derive(Debug, Clone)]
pub enum Curve {
    Identity,
    Affine {
        slope: f32,
        offset: f32,
    },
    Gamma {
        amplitude: f32,
        exponent: f32,
        offset: f32,
    },
    Table {
        values: Rc<[f32]>,
        discrete: bool,
    },
}

/// Immutable 3D RGB mapping with X=blue, Y=green, Z=red.
#[derive(Debug)]
pub struct ColorLut {
    pub(crate) extents: [u32; 3],
    pub(crate) pixels: Box<[Pixel]>,
}
impl ColorLut {
    pub fn extents(&self) -> [u32; 3] {
        self.extents
    }
    pub fn pixels(&self) -> &[Pixel] {
        &self.pixels
    }
}

#[derive(Debug, Clone)]
pub enum Filter {
    LookupTable3D {
        table: Rc<ColorLut>,
        premultiplied: bool,
    },
    Opacity(f32),
    Saturation(f32),
    Premultiply,
    Unpremultiply,
    ColorMatrix {
        rows: [f32; 20],
        premultiplied: bool,
        clamp: bool,
    },
    Transfer {
        channels: Box<[Curve; 4]>,
        clamp: bool,
    },
    ColorCube {
        table: Rc<[Pixel]>,
        edge: u32,
        premultiplied: bool,
    },
    Arithmetic {
        coefficients: Pixel,
        clamp: bool,
    },
    Blend(u32),
    Composite(u32),
    Affine {
        inverse: [f32; 6],
        interpolation: u32,
        hard_edges: bool,
        sharpness: f32,
    },
    Border([u32; 2]),
    Tile(Pixel),
    Crop(Pixel),
    Gaussian {
        axis: usize,
        weights: Rc<[f32]>,
        hard_edges: bool,
        tint: Option<Pixel>,
    },
    Convolve {
        size: [u32; 2],
        step: [f32; 2],
        offset: [f32; 2],
        kernel: Rc<[f32]>,
        divisor: f32,
        bias: f32,
        interpolation: u32,
        preserve_alpha: bool,
        hard_edges: bool,
        clamp: bool,
    },
}

#[derive(Debug, Clone)]
pub struct FilterPass {
    /// Logical output and input pixel extents, excluding tile padding.
    pub extent: [u32; 2],
    pub input_pixels: [[u32; 2]; 2],
    pub origin: [f32; 2],
    pub inputs: [Pixel; 2],
    pub opaque: [bool; 2],
    pub second: Option<Image>,
    pub stages: Vec<Filter>,
}
