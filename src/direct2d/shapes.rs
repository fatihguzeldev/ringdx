use super::{
    geometry::{Geometry, Mask, Mesh, StrokeStyle},
    text::upload_mask,
    *,
};
use crate::graphics::{Image, PixelFormat, TypedFormat};
use std::{collections::HashMap, rc::Weak};

#[derive(Default)]
pub(super) struct Masks(HashMap<*const Mask, (Weak<Mask>, Image)>);
impl Masks {
    pub(super) fn upload(&mut self, mask: &Rc<Mask>) -> Result<Image> {
        let key = Rc::as_ptr(mask);
        if let Some((_, image)) = self.0.get(&key) {
            return Ok(image.clone());
        }
        let [l, t, r, b] = mask.bounds;
        let size = [l.abs_diff(r), t.abs_diff(b)];
        let image = Image::new(size[0], size[1], PixelFormat::Typed(TypedFormat::R8Unorm))?;
        upload_mask(&image, [0, 0], size, &mask.coverage)?;
        self.0.retain(|_, (weak, _)| weak.strong_count() != 0);
        if self.0.len() >= 64 {
            self.0.clear();
        }
        self.0.insert(key, (Rc::downgrade(mask), image.clone()));
        Ok(image)
    }
}

impl Brush {
    pub(super) fn validate_opacity_fill(&self, device: &Device, opacity: &Brush) -> Result<()> {
        device.validate(self.device())?;
        device.validate(opacity.device())?;
        if !self.is_bitmap_brush() || self.image_properties().is_none_or(|p| p.extend != [0; 2]) {
            return Err(Error::INCOMPATIBLE_BRUSH_TYPES);
        }
        Ok(())
    }
}

impl RenderTarget {
    fn paint_mask(
        &mut self,
        brush: &Brush,
        mask: Result<Rc<Mask>>,
        opacity: Option<&Brush>,
        offset: Point,
    ) {
        let mask = match mask {
            Ok(m) => m,
            Err(e) => return self.fail(e),
        };
        if mask.coverage.is_empty() {
            return;
        }
        let image = match self.masks.upload(&mask) {
            Ok(i) => i,
            Err(e) => return self.fail(e),
        };
        let bounds = std::array::from_fn(|i| mask.bounds[i] as f32 + offset[i % 2]);
        if brush.image_properties().is_some() {
            if let Err(error) = self.fill_masked_image(bounds, image, brush, opacity) {
                self.fail(error);
            }
            return;
        }
        let ink = match brush.ink_in(self.device(), self.transform()) {
            Ok(i) => i,
            Err(e) => return self.fail(e),
        };
        let coords = [0., 0., image.width() as f32, image.height() as f32];
        self.emit_mask(bounds, image, coords, &ink);
    }
    fn device_clip(&self) -> [i32; 4] {
        let [l, t, r, b] = self.clip;
        [l.floor(), t.floor(), r.ceil(), b.ceil()].map(|v| v as i32)
    }
    pub fn fill_device_mesh(&mut self, mesh: &geometry::DeviceMesh, brush: &Brush) {
        if self.state.antialias != Antialias::Aliased {
            return self.fail(Error::WRONG_STATE);
        }
        if self.capture(|| Command::Mesh(mesh.clone(), brush.clone())) {
            return;
        }
        match mesh.validate(self.device()) {
            Ok(data) => self.fill_mesh(data, brush),
            Err(error) => self.fail(error),
        }
    }

    pub fn fill_mesh(&mut self, mesh: &Mesh, brush: &Brush) {
        if !self.active() {
            return;
        }
        if !mesh.factory().same_object(self.device().factory()) {
            return self.fail(Error::WRONG_FACTORY);
        }
        // Moving an unclipped realization by whole pixels does not change
        // any coverage samples. Keep the mask and its backing in local space.
        let mut m = self.transform();
        let mut clip = self.device_clip();
        let mut offset = [0.; 2];
        let [l, t, r, b] = m.bounds(mesh.bounds());
        if l >= clip[0] as f32
            && t >= clip[1] as f32
            && r <= clip[2] as f32
            && b <= clip[3] as f32
            && m.0[4].abs() < 16_777_216.
            && m.0[5].abs() < 16_777_216.
        {
            offset = [m.0[4].floor(), m.0[5].floor()];
            m.0[4] -= offset[0];
            m.0[5] -= offset[1];
            clip = [i32::MIN, i32::MIN, i32::MAX, i32::MAX];
        }
        let mask = mesh.mask(m, clip, self.state.antialias == Antialias::Aliased);
        self.paint_mask(brush, mask, None, offset);
    }
    fn geometry(
        &mut self,
        g: &Geometry,
        brush: &Brush,
        stroke: Option<(f32, Option<&StrokeStyle>)>,
        opacity: Option<&Brush>,
    ) {
        if self.capture(|| match (stroke, opacity) {
            (Some((width, style)), _) => {
                Command::Stroke(g.clone(), brush.clone(), width, style.cloned())
            }
            (None, Some(alpha)) => {
                Command::OpacityGeometry(g.clone(), brush.clone(), alpha.clone())
            }
            (None, None) => Command::Geometry(g.clone(), brush.clone()),
        }) || !self.active()
        {
            return;
        }
        if !g.factory().same_object(self.device().factory()) {
            return self.fail(Error::WRONG_FACTORY);
        }
        if let Some(alpha) = opacity
            && let Err(error) = brush.validate_opacity_fill(self.device(), alpha)
        {
            return self.fail(error);
        }
        let mask = g.mask_with_dpi(
            self.state.transform,
            self.unit_scale(),
            self.device_clip(),
            stroke,
            self.state.antialias == Antialias::Aliased,
        );
        self.paint_mask(brush, mask, opacity, [0.; 2]);
    }
    pub fn fill_geometry(&mut self, g: &Geometry, brush: &Brush) {
        self.geometry(g, brush, None, None);
    }
    pub fn fill_geometry_with_opacity(&mut self, g: &Geometry, brush: &Brush, opacity: &Brush) {
        self.geometry(g, brush, None, Some(opacity));
    }
    pub fn draw_geometry(
        &mut self,
        g: &Geometry,
        brush: &Brush,
        width: f32,
        style: Option<&StrokeStyle>,
    ) {
        self.geometry(g, brush, Some((width, style)), None);
    }
    pub fn draw_line(
        &mut self,
        from: Point,
        to: Point,
        brush: &Brush,
        width: f32,
        style: Option<&StrokeStyle>,
    ) {
        if !self.drawing() {
            return;
        }
        let g = self.device().factory().create_path_geometry();
        let mut sink = match g.open() {
            Ok(sink) => sink,
            Err(e) => return self.fail(e),
        };
        sink.begin_figure(from, false);
        sink.add_line(to);
        sink.end_figure(false);
        if let Err(e) = sink.close() {
            return self.fail(e);
        }
        self.draw_geometry(&g, brush, width, style);
    }
    pub fn draw_rectangle(
        &mut self,
        rect: Rect,
        brush: &Brush,
        width: f32,
        style: Option<&StrokeStyle>,
    ) {
        match self.device().factory().create_rectangle_geometry(rect) {
            Ok(g) => self.draw_geometry(&g, brush, width, style),
            Err(e) => self.fail(e),
        }
    }
    pub fn draw_ellipse(
        &mut self,
        center: Point,
        radii: Point,
        brush: &Brush,
        width: f32,
        style: Option<&StrokeStyle>,
    ) {
        match self
            .device()
            .factory()
            .create_ellipse_geometry(center, radii)
        {
            Ok(g) => self.draw_geometry(&g, brush, width, style),
            Err(e) => self.fail(e),
        }
    }
}
