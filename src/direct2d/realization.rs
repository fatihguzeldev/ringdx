use super::{
    geometry::{Geometry, Mesh, StrokeStyle},
    *,
};

/// Geometry-space mesh retained independently of the original path and brush.
#[derive(Clone)]
pub struct GeometryRealization {
    device: Device,
    mesh: Mesh,
}
impl GeometryRealization {
    pub fn mesh(&self) -> &Mesh {
        &self.mesh
    }
    pub fn device(&self) -> &Device {
        &self.device
    }
}
impl Device {
    fn realize_geometry(
        &self,
        geometry: &Geometry,
        tolerance: f32,
        stroke: Option<(f32, Option<&StrokeStyle>)>,
    ) -> Result<GeometryRealization> {
        if !self.factory().same_object(geometry.factory()) {
            return Err(Error::WRONG_FACTORY);
        }
        if !tolerance.is_finite() || tolerance <= 0. {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.dxgi_device()
            .check_live()
            .map_err(|_| Error::RECREATE_TARGET)?;
        let mesh = geometry.tessellate(tolerance, stroke)?;
        Ok(GeometryRealization {
            device: self.clone(),
            mesh,
        })
    }
    pub fn create_filled_geometry_realization(
        &self,
        geometry: &Geometry,
        tolerance: f32,
    ) -> Result<GeometryRealization> {
        self.realize_geometry(geometry, tolerance, None)
    }
    pub fn create_stroked_geometry_realization(
        &self,
        geometry: &Geometry,
        tolerance: f32,
        width: f32,
        style: Option<&StrokeStyle>,
    ) -> Result<GeometryRealization> {
        self.realize_geometry(geometry, tolerance, Some((width, style)))
    }
}
impl RenderTarget {
    pub fn draw_geometry_realization(&mut self, geometry: &GeometryRealization, brush: &Brush) {
        if self.capture(|| Command::Realization(geometry.clone(), brush.clone())) || !self.active()
        {
            return;
        }
        if let Err(e) = self.device().validate(geometry.device()) {
            return self.fail(e);
        }
        self.fill_mesh(geometry.mesh(), brush)
    }
}
impl Matrix {
    /// The larger singular value is the half-sum of the two hypotenuses.
    pub fn maximum_scale_factor(self) -> f32 {
        let [a, b, c, d, _, _] = self.0.map(f64::from);
        (0.5 * ((a + d).hypot(b - c) + (a - d).hypot(b + c))) as f32
    }
}
#[test]
fn scale_ignores_translation_and_avoids_squared_overflow() {
    assert_eq!(Matrix::scale([1e35, -1e-20]).maximum_scale_factor(), 1e35);
    assert_eq!(Matrix::scale([0., 0.]).maximum_scale_factor(), 0.);
    assert_eq!(Matrix::rotate(51., [9., 1.]).maximum_scale_factor(), 1.);
    assert!(
        (Matrix([1., 2., 0., 1., 1e25, -4.]).maximum_scale_factor() - (1. + 2f32.sqrt())).abs()
            < 1e-6
    );
}
