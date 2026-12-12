//! Ordered image operations. The producer resolves transforms and snapshots
//! brushes before appending each instance. Spans may only join adjacent draws.
use super::Image;
use std::ops::Range;

#[repr(C)]
#[cfg_attr(target_arch = "wasm32", derive(bytemuck::Pod, bytemuck::Zeroable))]
#[derive(Clone, Copy, Debug, Default)]
pub struct Quad {
    /// Clipped device bounds and local-space shape bounds.
    pub bounds: [f32; 4],
    pub rect: [f32; 4],
    pub clip: [f32; 4],
    pub inverse: [f32; 4],
    /// Inverse translation and local corner radii.
    pub offset_radii: [f32; 4],
    /// Premultiplied tint, or white multiplied by bitmap opacity.
    pub color: [f32; 4],
    /// Source pixel bounds, or endpoints of a gradient in local space.
    pub source: [f32; 4],
    /// Target extent, paint mode and edge antialias flag.
    pub params: [f32; 4],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Composite {
    SourceOver,
    Copy,
    Add,
}

#[derive(Clone, Debug)]
pub struct Span {
    pub target: Image,
    pub source: Option<Image>,
    pub instances: Range<u32>,
    pub composite: Composite,
    pub opaque: bool,
}
#[derive(Default, Clone)]
pub struct Overlay {
    pub quads: Vec<Quad>,
    pub spans: Vec<Span>,
}
