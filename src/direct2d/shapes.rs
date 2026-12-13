use super::{
    brush::Ink,
    geometry::{Geometry, Mask, Mesh, StrokeStyle},
    text::upload_mask,
    *,
};
use crate::graphics::{Image, PixelFormat, TypedFormat};
use std::{collections::HashMap, rc::Weak};

#[derive(Default)]
pub(super) struct Masks(HashMap<*const Mask, (Weak<Mask>, Image)>);
impl Masks {
    fn upload(&mut self, mask: &Rc<Mask>) -> Result<Image> {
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

impl RenderTarget {
    fn paint_mask(&mut self, brush: &Brush, mask: Result<Rc<Mask>>) {
        let mask = match mask {
            Ok(m) => m,
            Err(e) => return self.fail(e),
        };
        if mask.coverage.is_empty() {
            return;
        }
        let ink = match brush.ink(self.device()) {
            Ok(i) if i.source.is_none() => i,
            Ok(_) => return self.fail(Error::UNSUPPORTED),
            Err(e) => return self.fail(e),
        };
        let image = match self.masks.upload(&mask) {
            Ok(i) => i,
            Err(e) => return self.fail(e),
        };
        let coords = [0., 0., image.width() as f32, image.height() as f32];
        let fill = Ink {
            color: ink.color,
            source: Some(image),
            coords,
            mode: 3,
        };
        self.emit(
            mask.bounds.map(|v| v as f32),
            [0.; 2],
            Matrix::IDENTITY,
            fill,
            self.state.blend,
        );
    }
    fn device_clip(&self) -> [i32; 4] {
        let [l, t, r, b] = self.clip;
        [l.floor(), t.floor(), r.ceil(), b.ceil()].map(|v| v as i32)
    }
    pub fn fill_mesh(&mut self, mesh: &Mesh, brush: &Brush) {
        if !self.active() {
            return;
        }
        if !mesh.factory().same_object(self.device().factory()) {
            return self.fail(Error::WRONG_FACTORY);
        }
        let mask = mesh.mask(
            self.transform(),
            self.device_clip(),
            self.state.antialias == Antialias::Aliased,
        );
        self.paint_mask(brush, mask);
    }
    fn geometry(
        &mut self,
        g: &Geometry,
        brush: &Brush,
        stroke: Option<(f32, Option<&StrokeStyle>)>,
    ) {
        if !self.active() {
            return;
        }
        if !g.factory().same_object(self.device().factory()) {
            return self.fail(Error::WRONG_FACTORY);
        }
        let mask = g.mask_with_dpi(
            self.state.transform,
            Matrix::scale(self.dpi().map(|d| d / 96.)),
            self.device_clip(),
            stroke,
            self.state.antialias == Antialias::Aliased,
        );
        self.paint_mask(brush, mask);
    }
    pub fn fill_geometry(&mut self, g: &Geometry, brush: &Brush) {
        self.geometry(g, brush, None);
    }
    pub fn draw_geometry(
        &mut self,
        g: &Geometry,
        brush: &Brush,
        width: f32,
        style: Option<&StrokeStyle>,
    ) {
        self.geometry(g, brush, Some((width, style)));
    }
    pub fn draw_line(
        &mut self,
        from: Point,
        to: Point,
        brush: &Brush,
        width: f32,
        style: Option<&StrokeStyle>,
    ) {
        if !self.active() {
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
