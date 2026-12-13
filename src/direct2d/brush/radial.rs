use super::*;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RadialGradient {
    pub center: Point,
    pub origin_offset: Point,
    pub radii: Point,
}
impl RadialGradient {
    fn validate(self) -> Result<()> {
        if !self
            .center
            .into_iter()
            .chain(self.origin_offset)
            .all(f32::is_finite)
            || !self.radii.into_iter().all(|v| v.is_finite() && v >= 0.)
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(())
    }

    pub(super) fn ink(self, stops: &GradientStops, m: Matrix, opacity: f32) -> Ink {
        let [cx, cy] = m.point(self.center);
        let Some(inv) = Matrix::scale(self.radii).then(m).inverse() else {
            return Ink::solid([0.; 4]);
        };
        // Inverse-transform into the unit circle. Rotating both the sample
        // and focus leaves the gradient unchanged, so eliminate one matrix
        // coefficient instead of growing every sprite and solid quad.
        let [a, b, c, d, _, _] = inv.0.map(f64::from);
        let sx = a.hypot(b);
        let (u, v) = (a / sx, b / sx);
        let [rx, ry] = self.radii.map(f64::from);
        let [ox, oy] = self.origin_offset.map(f64::from);
        let (fx, fy) = (ox / rx, oy / ry);
        let coords = [cx, cy, sx as f32, (u * d - v * c) as f32];
        let color = [
            (u * fx + v * fy) as f32,
            (u * fy - v * fx) as f32,
            (u * c + v * d) as f32,
            opacity,
        ];
        if !coords.into_iter().chain(color).all(f32::is_finite) {
            return Ink::solid([0.; 4]);
        }
        Ink {
            color,
            source: Some(stops.0.ramp.clone()),
            coords,
            mode: 7 | ((stops.extend() as u32) << 4),
        }
    }
}

impl Device {
    pub fn create_radial_gradient_brush(
        &self,
        properties: RadialGradient,
        stops: &GradientStops,
    ) -> Result<Brush> {
        self.validate(&stops.0.device)?;
        properties.validate()?;
        Ok(self.brush(Paint::Radial(stops.clone(), Cell::new(properties))))
    }
}

impl Brush {
    pub fn radial_gradient(&self) -> Option<(&GradientStops, RadialGradient)> {
        let Paint::Radial(stops, props) = &self.0.paint else {
            return None;
        };
        Some((stops, props.get()))
    }
    pub fn set_radial_gradient(&self, properties: RadialGradient) -> Result<()> {
        let Paint::Radial(_, props) = &self.0.paint else {
            return Err(Error::WRONG_STATE);
        };
        properties.validate()?;
        props.set(properties);
        Ok(())
    }
}

#[test]
fn radial_axes_and_focal_offset_survive_shear_reflection_and_masking() {
    let (mut gpu, device, mut target) = crate::direct2d::tests::setup();
    let stops = device
        .create_gradient_stops(&[
            GradientStop {
                position: 0.,
                color: [0., 0., 0., 1.],
            },
            GradientStop {
                position: 1.,
                color: [1.; 4],
            },
        ])
        .unwrap();
    let props = RadialGradient {
        center: [8., 5.],
        origin_offset: [2., -1.],
        radii: [8., 4.],
    };
    let brush = device.create_radial_gradient_brush(props, &stops).unwrap();
    brush.set_opacity(0.5);
    let m = Matrix([1., 0.25, 0.5, -1., 0., 10.]);
    brush.set_transform(m);
    let g = device
        .factory()
        .create_rectangle_geometry([0., 0., 16., 16.])
        .unwrap();
    let world = Matrix::translation([1., 2.]);
    target.begin_draw();
    target.set_transform(world);
    target.fill_geometry(&g, &brush);
    assert_eq!(
        brush.set_radial_gradient(RadialGradient {
            radii: [1., -1.],
            ..props
        }),
        Err(Error::INVALID_ARGUMENT)
    );
    assert_eq!(brush.radial_gradient().unwrap().1, props);
    brush
        .set_radial_gradient(RadialGradient {
            origin_offset: [0.; 2],
            ..props
        })
        .unwrap();
    target.fill_rectangle([0., 0., 16., 16.], &brush);
    target.end_draw(&mut gpu).unwrap();
    let frame = &gpu.frames[0];
    assert_eq!(frame.spans.len(), 2);
    assert!(frame.spans[0].mask.is_some());
    assert!(frame.spans[1].mask.is_none());
    let [masked, rect] = &frame.quads[..] else {
        panic!()
    };
    assert_eq!(rect.params[2], 7.);
    assert_eq!(masked.params[2], 71.);
    assert_eq!(rect.color[..2], [0.; 2]);
    assert_eq!(masked.color[3], 0.5);
    let project = |p| {
        let [x, y] = m.then(world).point(p);
        let [cx, cy, sx, sy] = masked.source;
        [(x - cx) * sx + (y - cy) * masked.color[2], (y - cy) * sy]
    };
    let unit_x = project([16., 5.]);
    let unit_y = project([8., 9.]);
    assert!((unit_x[0].hypot(unit_x[1]) - 1.).abs() < 1e-5);
    assert!((unit_y[0].hypot(unit_y[1]) - 1.).abs() < 1e-5);
    assert!((unit_x[0] * unit_y[0] + unit_x[1] * unit_y[1]).abs() < 1e-5);
    let focus = project([10., 4.]);
    for (actual, expected) in focus.into_iter().zip(masked.color) {
        assert!((actual - expected).abs() < 1e-5);
    }
}
