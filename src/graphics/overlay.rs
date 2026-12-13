//! Ordered image operations. The producer resolves transforms and snapshots
//! brushes before appending each instance. Spans may only join adjacent draws.
use super::Image;
use std::ops::Range;
mod filter;
pub use filter::{ColorLut, Curve, Filter, FilterPass};

pub(crate) const SPLIT_IMAGE: u32 = 4096;

/// For colored triangles (params.z = -1), rect and inverse.xy hold screen
/// points A, B and C. offset_radii, color and source hold their straight
/// RGBA values. params.w packs two bits per AB, BC and CA edge.
#[repr(C)]
#[cfg_attr(target_arch = "wasm32", derive(bytemuck::Pod, bytemuck::Zeroable))]
#[derive(Clone, Copy, Debug, Default)]
pub struct Quad {
    /// Clipped device bounds and local-space shape bounds.
    pub bounds: [f32; 4],
    pub rect: [f32; 4],
    pub clip: [f32; 4],
    pub inverse: [f32; 4],
    /// Inverse translation and local corner radii. Masked gradients use
    /// device-sized rectangular quads, with the mask origin in place of radii.
    pub offset_radii: [f32; 4],
    /// Premultiplied tint, or white multiplied by bitmap opacity. Radial
    /// paint stores normalized focus, inverse shear and opacity instead.
    /// Split images (SPLIT_IMAGE) store the local tile ownership rectangle.
    pub color: [f32; 4],
    /// Source bounds, linear endpoints, or radial center and inverse scales.
    pub source: [f32; 4],
    /// Target extent, paint mode and edge antialias flag.
    pub params: [f32; 4],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Composite {
    SourceOver,
    Copy,
    Add,
    Min,
    DestinationIn,
    DestinationOut,
}

#[derive(Clone, Debug)]
pub struct Span {
    pub filter: Option<Box<FilterPass>>,
    pub target: Image,
    pub source: Option<Image>,
    /// Optional R8 coverage page, independent of a gradient's color ramp.
    pub mask: Option<Image>,
    pub instances: Range<u32>,
    pub composite: Composite,
    pub opaque: bool,
}
#[derive(Default, Clone)]
pub struct Overlay {
    pub quads: Vec<Quad>,
    pub spans: Vec<Span>,
}

#[test]
fn shader_matches_the_packed_instance_layout() {
    assert_eq!(std::mem::size_of::<Quad>(), 128);
    let module = naga::front::wgsl::parse_str(include_str!("../webgpu/overlay.wgsl")).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&module)
    .unwrap();
    let (_, split) = module
        .constants
        .iter()
        .find(|(_, c)| c.name.as_deref() == Some("SPLIT_IMAGE"))
        .unwrap();
    assert!(matches!(
        module.global_expressions[split.init],
        naga::Expression::Literal(naga::Literal::U32(SPLIT_IMAGE))
    ));
    let layout = module
        .types
        .iter()
        .find(|(_, t)| t.name.as_deref() == Some("Quad"))
        .unwrap()
        .1;
    let naga::TypeInner::Struct { span, .. } = layout.inner else {
        panic!()
    };
    assert_eq!(span as usize, std::mem::size_of::<Quad>());
}

#[cfg(test)]
#[path = "../webgpu/overlay/packing.rs"]
mod packing;

#[test]
fn image_filter_records_preserve_stage_boundaries() {
    let module =
        naga::front::wgsl::parse_str(include_str!("../webgpu/overlay/filters.wgsl")).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&module)
    .unwrap();
    let pass = FilterPass {
        extent: [8, 9],
        input_pixels: [[13, 6], [3, 4]],
        origin: [-3., 2.],
        inputs: [[0.; 4]; 2],
        opaque: [false, true],
        second: None,
        stages: vec![
            Filter::Transfer {
                channels: Box::new([
                    Curve::Identity,
                    Curve::Table {
                        values: std::rc::Rc::from([0., 0.5, 1.]),
                        discrete: false,
                    },
                    Curve::Identity,
                    Curve::Identity,
                ]),
                clamp: true,
            },
            Filter::Opacity(0.3),
        ],
    };
    let data = packing::pack(&pass).unwrap();
    assert_eq!(&data[..4], &[-3., 2., 0., 1.]);
    assert_eq!(&data[12..16], &[13., 6., 3., 4.]);
    assert_eq!(&data[16..18], &[6., 27.]);
    assert_eq!(&data[27..], &[1., 30., 0.3]);
}
