mod blend;
mod commands;
pub use blend::BlendSource;
pub use commands::{Command, CommandList, CommandSink, StreamError};
mod gradient;
mod layer;
mod opacity;
use super::{
    brush::{Ink, premultiply},
    resources::Writer,
    *,
};
use crate::graphics::{
    Image, Renderer,
    overlay::{Chroma, Overlay, Quad, Span},
};
pub use layer::{Layer, LayerOptions, LayerParameters};

pub use crate::graphics::overlay::Composite as PrimitiveBlend;
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub enum Antialias {
    #[default]
    PerPrimitive,
    Aliased,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextAntialias {
    Default,
    Grayscale,
    Aliased,
    ClearType,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Interpolation {
    Nearest,
    Linear,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DrawError {
    pub error: Error,
    pub tags: [u64; 2],
}
pub type DrawResult = std::result::Result<(), DrawError>;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UnitMode {
    #[default]
    Dips,
    Pixels,
}

/// Effect allocations are context state, independent of drawing state blocks.
/// Zero precision inherits the inputs. A zero tile axis uses the requested extent.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RenderingControls {
    pub buffer_precision: u32,
    pub tile_size: [u32; 2],
}

#[derive(Clone, Copy, Debug)]
pub struct DrawingState {
    pub units: UnitMode,
    pub text_params: Option<crate::directwrite::RenderingParams>,
    pub transform: Matrix,
    pub tags: [u64; 2],
    pub antialias: Antialias,
    pub text_antialias: TextAntialias,
    pub blend: PrimitiveBlend,
}
impl Default for DrawingState {
    fn default() -> Self {
        Self {
            transform: Matrix::IDENTITY,
            units: UnitMode::Dips,
            text_params: None,
            tags: [0; 2],
            antialias: Antialias::PerPrimitive,
            text_antialias: TextAntialias::Default,
            blend: PrimitiveBlend::SourceOver,
        }
    }
}
pub struct StateBlock {
    factory: Factory,
    state: Cell<DrawingState>,
}
impl StateBlock {
    pub fn description(&self) -> DrawingState {
        self.state.get()
    }
    pub fn set_description(&self, state: DrawingState) {
        self.state.set(state);
    }
    pub fn factory(&self) -> &Factory {
        &self.factory
    }
}
impl Factory {
    pub fn create_drawing_state_block(&self, initial: DrawingState) -> StateBlock {
        StateBlock {
            factory: self.clone(),
            state: Cell::new(initial),
        }
    }
}
pub(super) fn intersection(a: Rect, b: Rect) -> Rect {
    [
        a[0].max(b[0]),
        a[1].max(b[1]),
        a[2].min(b[2]),
        a[3].min(b[3]),
    ]
}
pub(super) fn empty(r: Rect) -> bool {
    r[0] >= r[2] || r[1] >= r[3]
}

pub struct RenderTarget {
    device: Device,
    bitmap: Option<Bitmap>,
    command_target: Option<Rc<CommandList>>,
    recorders: Vec<commands::Writer>,
    dpi: Point,
    pub(super) state: DrawingState,
    controls: RenderingControls,
    pub(super) clip: Rect,
    clips: Vec<Rect>,
    layers: Vec<layer::Active>,
    pool: Vec<Image>,
    writers: Vec<Writer>,
    current: Option<u64>,
    readers: std::collections::HashMap<u64, resources::Reader>,
    failure: Option<DrawError>,
    recording: bool,
    admission: (u64, RenderingPriority),
    pub(super) frame: Overlay,
    pub(super) effects: Vec<effects::Publication>,
    pub(super) masks: super::shapes::Masks,
    pub(super) glyphs: super::text::Atlas,
    pub(super) strikes: Rc<std::cell::RefCell<text::Strikes>>,
}

impl Device {
    pub fn create_render_target(&self, bitmap: &Bitmap) -> Result<RenderTarget> {
        self.validate(bitmap.device())?;
        let mut target = self.create_device_context();
        target.bitmap = Some(bitmap.clone());
        target.dpi = bitmap.dpi();
        Ok(target)
    }
    pub fn create_device_context(&self) -> RenderTarget {
        RenderTarget {
            device: self.clone(),
            bitmap: None,
            command_target: None,
            recorders: Vec::new(),
            dpi: self.factory().desktop_dpi(),
            state: Default::default(),
            controls: Default::default(),
            clip: [0.; 4],
            clips: Vec::new(),
            layers: Vec::new(),
            pool: Vec::new(),
            writers: Vec::new(),
            current: None,
            readers: Default::default(),
            failure: None,
            recording: false,
            admission: Default::default(),
            frame: Default::default(),
            effects: vec![],
            masks: Default::default(),
            glyphs: Default::default(),
            strikes: self.color_glyph_cache(),
        }
    }
    pub fn create_surface_render_target(
        &self,
        surface: crate::dxgi::BackBuffer,
        alpha: AlphaMode,
        dpi: Point,
    ) -> Result<RenderTarget> {
        self.create_render_target(&self.from_surface(surface, alpha, dpi)?)
    }
}

impl RenderTarget {
    pub fn device(&self) -> &Device {
        &self.device
    }
    pub fn target(&self) -> Option<Bitmap> {
        self.bitmap.clone()
    }
    pub fn dpi(&self) -> Point {
        self.dpi
    }
    pub fn set_dpi(&mut self, dpi: Point) {
        if dpi == [0.; 2] {
            self.dpi = self.device().factory().desktop_dpi();
        } else if valid_dpi(dpi) {
            self.dpi = dpi;
        }
    }
    pub fn pixel_size(&self) -> [u32; 2] {
        self.bitmap.as_ref().map_or([0; 2], Bitmap::pixel_size)
    }
    pub fn size(&self) -> Point {
        let size = self.pixel_size();
        std::array::from_fn(|i| size[i] as f32 * 96. / self.dpi[i])
    }
    pub fn rendering_controls(&self) -> RenderingControls {
        self.controls
    }
    pub fn set_rendering_controls(&mut self, controls: RenderingControls) {
        if !matches!(controls.buffer_precision, 0 | 1 | 4)
            || controls
                .tile_size
                .iter()
                .any(|&n| n > self.device().maximum_bitmap_size())
        {
            return self.fail(Error::INVALID_ARGUMENT);
        }
        self.controls = controls;
    }
    pub fn state(&self) -> DrawingState {
        self.state
    }
    pub fn set_tags(&mut self, tags: [u64; 2]) {
        self.state.tags = tags;
        self.capture_setting(|| Command::Tags(tags));
    }
    pub fn set_transform(&mut self, m: Matrix) {
        self.state.transform = m;
        self.capture_setting(|| Command::Transform(m));
    }
    pub fn set_antialias_mode(&mut self, mode: Antialias) {
        self.state.antialias = mode;
        self.capture_setting(|| Command::Antialias(mode));
    }
    pub fn set_text_antialias_mode(&mut self, mode: TextAntialias) {
        self.state.text_antialias = mode;
        self.capture_setting(|| Command::TextAntialias(mode));
    }
    pub fn set_unit_mode(&mut self, mode: UnitMode) {
        self.state.units = mode;
        self.capture_setting(|| Command::UnitMode(mode));
    }
    pub fn set_text_rendering_params(
        &mut self,
        params: Option<crate::directwrite::RenderingParams>,
    ) {
        if let Some(value) = params
            && let Err(e) = value.validate()
        {
            return self.fail(e.into());
        }
        self.state.text_params = params;
        self.capture_setting(|| Command::TextRenderingParams(params));
    }
    pub fn set_primitive_blend(&mut self, mode: PrimitiveBlend) {
        self.state.blend = mode;
        self.capture_setting(|| Command::Blend(mode));
    }
    pub fn save_drawing_state(&mut self, block: &StateBlock) {
        if !self.device().factory().same_object(&block.factory) {
            return self.fail(Error::WRONG_FACTORY);
        }
        block.state.set(self.state);
    }
    pub fn restore_drawing_state(&mut self, block: &StateBlock) {
        if !self.device().factory().same_object(&block.factory) {
            return self.fail(Error::WRONG_FACTORY);
        }
        self.state = block.state.get();
        if self.command_target.is_some() {
            self.capture_state();
        }
    }
    pub fn create_compatible_render_target(
        &self,
        logical: Option<Point>,
        pixels: Option<[u32; 2]>,
        alpha: Option<AlphaMode>,
    ) -> Result<Self> {
        self.create_compatible_render_target_with_format(logical, pixels, None, alpha)
    }
    pub fn create_compatible_render_target_with_format(
        &self,
        logical: Option<Point>,
        pixels: Option<[u32; 2]>,
        format: Option<crate::graphics::PixelFormat>,
        alpha: Option<AlphaMode>,
    ) -> Result<Self> {
        self.device()
            .create_render_target(&self.compatible_bitmap(logical, pixels, format, alpha)?)
    }
    pub(crate) fn compatible_bitmap(
        &self,
        logical: Option<Point>,
        pixels: Option<[u32; 2]>,
        format: Option<crate::graphics::PixelFormat>,
        alpha: Option<AlphaMode>,
    ) -> Result<Bitmap> {
        if logical.is_some_and(|v| !valid_dpi(v)) {
            return Err(Error::INVALID_ARGUMENT);
        }
        let size = pixels.unwrap_or_else(|| {
            logical.map_or_else(
                || self.pixel_size(),
                |dims| std::array::from_fn(|i| (dims[i] * self.dpi[i] / 96.).ceil() as u32),
            )
        });
        let dpi = logical.map_or(self.dpi, |dims| {
            std::array::from_fn(|i| size[i] as f32 * 96. / dims[i])
        });
        let bitmap = self.device().create_bitmap(
            size,
            format
                .or_else(|| self.bitmap.as_ref().map(Bitmap::pixel_format))
                .ok_or(Error::INVALID_TARGET)?,
            alpha.unwrap_or(AlphaMode::Premultiplied),
            dpi,
            None,
        )?;
        bitmap.with_properties(Bitmap::TARGET, None)
    }
    pub(super) fn unit_scale(&self) -> Matrix {
        match self.state.units {
            UnitMode::Dips => Matrix::scale(self.dpi.map(|x| x / 96.)),
            UnitMode::Pixels => Matrix::IDENTITY,
        }
    }
    pub(super) fn transform(&self) -> Matrix {
        self.state.transform.then(self.unit_scale())
    }
    pub(crate) fn fail(&mut self, error: Error) {
        self.failure.get_or_insert(DrawError {
            error,
            tags: self.state.tags,
        });
    }
    pub(super) fn opaque(&self) -> bool {
        self.layers.last().map_or_else(
            || self.bound().alpha_mode() == AlphaMode::Ignore,
            |layer| layer.ignore_alpha,
        )
    }
    fn bound(&self) -> &Bitmap {
        self.bitmap.as_ref().expect("validated target")
    }
    fn reserve(&mut self, bitmap: &Bitmap) -> Result<()> {
        let id = bitmap.storage_id();
        if !self.writers.iter().any(|writer| writer.id == id) {
            // Our own earlier reads precede this write in the same ordered batch.
            if bitmap.image().overlay_readers() == Some(1) {
                self.readers.remove(&id);
            }
            self.writers.push(bitmap.acquire()?);
        }
        self.current = Some(id);
        Ok(())
    }
    pub fn set_target(&mut self, bitmap: Option<&Bitmap>) {
        if !self.layers.is_empty() || !self.clips.is_empty() || self.command_stack_open() {
            return self.fail(Error::WRONG_STATE);
        }
        if let Some(b) = bitmap {
            if let Err(e) = self.device.validate(b.device()) {
                return self.fail(e);
            }
            if self.recording
                && let Err(e) = self.reserve(b)
            {
                return self.fail(e);
            }
        } else {
            self.current = None;
        }
        self.command_target = None;
        self.bitmap = bitmap.cloned();
        let [w, h] = self.pixel_size();
        self.clip = [0., 0., w as f32, h as f32];
    }
    pub(super) fn active(&mut self) -> bool {
        if !self.recording
            || self.current.is_none()
            || self.current != self.bitmap.as_ref().map(Bitmap::storage_id)
        {
            self.fail(Error::WRONG_STATE);
        }
        self.failure.is_none()
    }
    pub(crate) fn is_drawing(&self) -> bool {
        self.recording
    }
    pub fn begin_draw(&mut self) {
        if self.recording {
            return self.fail(Error::WRONG_STATE);
        }
        self.recording = true;
        self.admission = self.device.admit();
        if let Some(list) = self.command_target.clone() {
            if let Err(error) = self.set_command_target(&list) {
                self.fail(error);
            }
        } else {
            let target = self.target();
            self.set_target(target.as_ref());
        }
    }
    fn submit(&mut self, renderer: &mut impl Renderer) -> DrawResult {
        if !self.recording {
            self.fail(Error::WRONG_STATE);
        }
        if !self.writers.is_empty() || !self.recorders.is_empty() {
            let result = self.device().check(renderer).and_then(|()| {
                if !self.writers.is_empty() {
                    if !self.frame.spans.is_empty() {
                        renderer.overlay(&self.frame)?;
                    }
                    renderer.submit_pending()?;
                }
                Ok(())
            });
            if let Err(e) = result {
                self.fail(e);
            }
        }
        for effect in self.effects.drain(..) {
            if self.failure.is_none() {
                effect.publish(self.device.maximum_texture_memory());
            }
        }
        self.frame.quads.clear();
        self.frame.spans.clear();
        self.readers.clear();
        self.admission = self.device.admit();
        self.failure.take().map_or(Ok(()), Err)
    }
    // The image leases already exclude a writer from any other reader or
    // writer, including aliases. Each context contributes one indivisible
    // batch. Only concurrent readers can compete for a bitmap flush.
    pub(crate) fn flush_bitmap<'a>(
        renderer: &mut impl Renderer,
        bitmap: &Bitmap,
        contexts: impl Iterator<Item = &'a mut RenderTarget>,
    ) {
        let id = bitmap.storage_id();
        let mut ready: Vec<_> = contexts
            .filter(|ctx| {
                ctx.recording
                    && ctx.device.same_object(bitmap.device())
                    && (ctx.readers.contains_key(&id) || ctx.writers.iter().any(|w| w.id == id))
            })
            .collect();
        ready.sort_unstable_by_key(|ctx| ctx.admission.0);
        let (mut normal, mut low): (std::collections::VecDeque<_>, _) = ready
            .into_iter()
            .partition(|ctx| ctx.admission.1 == RenderingPriority::Normal);
        let mut streak = 0;
        while !normal.is_empty() || !low.is_empty() {
            let promote = normal.is_empty() || streak == 8 && !low.is_empty();
            let context = if promote {
                low.pop_front()
            } else {
                normal.pop_front()
            }
            .unwrap();
            match context.submit(renderer) {
                Ok(()) if promote => streak = 0,
                Ok(()) => streak += 1,
                Err(draw) => context.failure = Some(draw),
            }
        }
    }
    pub(super) fn prepare_copy(&mut self, renderer: &mut impl Renderer) -> Result<()> {
        if !self.layers.is_empty() || !self.clips.is_empty() {
            return Err(Error::RENDER_TARGET_HAS_LAYER_OR_CLIPRECT);
        }
        if self.recording {
            // Drain our pending draws and readers without releasing the writer.
            // An implicit flush must leave any tagged failure for Flush/EndDraw.
            if let Err(draw) = self.submit(renderer) {
                self.failure = Some(draw);
                return Err(draw.error);
            }
            if self.current == self.bitmap.as_ref().map(Bitmap::storage_id)
                && self.current.is_some()
            {
                return Ok(());
            }
        }
        self.bitmap
            .as_ref()
            .ok_or(Error::INVALID_TARGET)?
            .readable()
    }
    pub fn flush(&mut self, renderer: &mut impl Renderer) -> DrawResult {
        self.submit(renderer)
    }
    pub fn end_draw(&mut self, renderer: &mut impl Renderer) -> DrawResult {
        if !self.clips.is_empty() || !self.layers.is_empty() || self.command_stack_open() {
            self.fail(Error::PUSH_POP_UNBALANCED);
        }
        let result = self.submit(renderer);
        self.clips.clear();
        if let Some(first) = self.layers.first() {
            self.state.text_antialias = first.text_antialias;
        }
        self.layers.clear();
        self.writers.clear();
        self.recorders.clear();
        self.current = None;
        self.recording = false;
        result
    }
    pub fn push_axis_aligned_clip(&mut self, rect: Rect, mode: Antialias) {
        if self.capture(|| Command::PushClip(rect, mode)) || !self.active() {
            return;
        }
        let mut bounds = self.transform().bounds(rect);
        if mode == Antialias::Aliased {
            bounds = bounds.map(f32::round);
        }
        self.clips.push(self.clip);
        self.clip = intersection(self.clip, bounds);
    }
    pub fn pop_axis_aligned_clip(&mut self) {
        if self.capture(|| Command::PopClip) || !self.active() {
            return;
        }
        if self
            .layers
            .last()
            .is_some_and(|layer| layer.depth == self.clips.len())
        {
            return self.fail(Error::PUSH_POP_UNBALANCED);
        }
        match self.clips.pop() {
            Some(clip) => self.clip = clip,
            None => self.fail(Error::PUSH_POP_UNBALANCED),
        }
    }
    pub(super) fn emit(
        &mut self,
        rect: Rect,
        radii: Point,
        m: Matrix,
        ink: Ink,
        blend: PrimitiveBlend,
    ) {
        if let Some(quad) = self.projection().pack(rect, radii, m, &ink) {
            self.append_instances(&[quad], ink.source, None, blend);
        }
    }

    // Coverage lives in device pixels. A solid tint uses the ordinary
    // single-source path. Gradients keep their own coordinates and ramp.
    pub(super) fn emit_mask(&mut self, bounds: Rect, image: Image, coords: Rect, ink: &Ink) {
        self.emit_mask_with_blend(bounds, image, coords, ink, self.state.blend);
    }

    pub(super) fn emit_mask_with_blend(
        &mut self,
        bounds: Rect,
        image: Image,
        coords: Rect,
        ink: &Ink,
        blend: PrimitiveBlend,
    ) {
        // Masked COPY = (1 - coverage) * destination + coverage * source.
        // Reserve both draws before attenuating the destination.
        let blend = if blend == PrimitiveBlend::Copy {
            if self.frame.quads.len() > u32::MAX as usize - 2
                || self.frame.quads.try_reserve(2).is_err()
                || self.frame.spans.try_reserve(2).is_err()
            {
                return self.fail(Error::OUT_OF_MEMORY);
            }
            self.emit(
                bounds,
                [0.; 2],
                Matrix::IDENTITY,
                Ink {
                    color: [1.; 4],
                    source: Some(image.clone()),
                    coords,
                    mode: 3,
                },
                PrimitiveBlend::DestinationOut,
            );
            PrimitiveBlend::Add
        } else {
            blend
        };
        let Some(ramp) = &ink.source else {
            let fill = Ink {
                color: ink.color,
                source: Some(image),
                coords,
                mode: 3,
            };
            return self.emit(bounds, [0.; 2], Matrix::IDENTITY, fill, blend);
        };
        if let Some(mut quad) = self
            .projection()
            .pack(bounds, [0.; 2], Matrix::IDENTITY, ink)
        {
            quad.offset_radii[2..].copy_from_slice(&coords[..2]);
            quad.params[2] = (ink.mode | 64) as f32;
            self.append_instances(&[quad], Some(ramp.clone()), Some(image), blend);
        }
    }

    pub(super) fn projection(&self) -> Projection {
        let (target, origin) = self
            .layers
            .last()
            .map_or((self.bound().image(), [0.; 2]), |layer| {
                (&layer.image, layer.origin)
            });
        Projection {
            origin,
            clip: self.clip,
            size: [target.width(), target.height()],
            antialias: self.state.antialias,
        }
    }

    pub(super) fn append_instances(
        &mut self,
        quads: &[Quad],
        source: Option<Image>,
        mask: Option<Image>,
        blend: PrimitiveBlend,
    ) {
        self.append_planes(quads, source, mask, None, blend)
    }

    pub(super) fn append_planes(
        &mut self,
        quads: &[Quad],
        source: Option<Image>,
        mask: Option<Image>,
        chroma: Option<Chroma>,
        blend: PrimitiveBlend,
    ) {
        if quads.is_empty() {
            return;
        }
        let index = self.frame.quads.len() as u32;
        let Some(end) = u32::try_from(quads.len())
            .ok()
            .and_then(|len| index.checked_add(len))
        else {
            return self.fail(Error::OUT_OF_MEMORY);
        };
        if self.frame.quads.try_reserve(quads.len()).is_err() {
            return self.fail(Error::OUT_OF_MEMORY);
        }
        self.frame.quads.extend_from_slice(quads);
        let target = self
            .layers
            .last()
            .map_or(self.bitmap.as_ref().unwrap().image(), |layer| &layer.image);
        let opaque = self.opaque();
        if let Some(last) = self.frame.spans.last_mut()
            && last.filter.is_none()
            && last.composite == blend
            && last.opaque == opaque
            && last.target.id() == target.id()
            && last.source.as_ref().map(Image::id) == source.as_ref().map(Image::id)
            && last.chroma.as_deref().map(Chroma::key) == chroma.as_ref().map(Chroma::key)
            && last.mask.as_ref().map(Image::id) == mask.as_ref().map(Image::id)
        {
            last.instances.end = end;
        } else {
            self.frame.spans.push(Span {
                filter: None,
                target: target.clone(),
                source,
                mask,
                chroma: chroma.map(Box::new),
                instances: index..end,
                composite: blend,
                opaque,
            });
        }
    }
    pub fn clear(&mut self, color: Color) {
        if self.capture(|| Command::Clear(color)) || !self.active() {
            return;
        }
        let mut c = color;
        if self.opaque() {
            c[3] = 1.;
        }
        self.emit(
            self.clip,
            [0.; 2],
            Matrix::IDENTITY,
            Ink::solid(premultiply(c, 1.)),
            PrimitiveBlend::Copy,
        );
    }
    pub fn fill_rectangle(&mut self, rect: Rect, brush: &Brush) {
        self.fill_rounded_rectangle(rect, [0.; 2], brush);
    }
    pub fn fill_rounded_rectangle(&mut self, rect: Rect, radii: Point, brush: &Brush) {
        if self.capture(|| Command::Fill(rect, radii, brush.clone())) || !self.active() {
            return;
        }
        if brush.image_properties().is_some() {
            if let Err(e) = self.fill_image_brush(rect, radii, brush) {
                self.fail(e);
            }
            return;
        }
        match brush.ink(self.device()) {
            Ok(ink) => self.emit(rect, radii, self.transform(), ink, self.state.blend),
            Err(e) => self.fail(e),
        }
    }
    pub fn fill_ellipse(&mut self, [x, y]: Point, [rx, ry]: Point, brush: &Brush) {
        self.fill_rounded_rectangle([x - rx, y - ry, x + rx, y + ry], [rx, ry], brush);
    }
    pub(crate) fn bitmap_size(&self, bitmap: &Bitmap) -> Point {
        match self.state.units {
            UnitMode::Pixels => bitmap.pixel_size().map(|p| p as f32),
            UnitMode::Dips => bitmap.size(),
        }
    }
    pub fn draw_bitmap(
        &mut self,
        bitmap: &Bitmap,
        destination: Rect,
        source: Option<Rect>,
        opacity: f32,
        mode: Interpolation,
    ) {
        if self.capture(|| Command::Bitmap(bitmap.clone(), destination, source, opacity, mode))
            || !self.active()
        {
            return;
        }
        match self.bitmap_ink(bitmap, destination, source, opacity, mode) {
            Ok(Some((dst, ink))) => {
                self.emit(dst, [0.; 2], self.transform(), ink, self.state.blend)
            }
            Ok(None) => {}
            Err(error) => self.fail(error),
        }
    }
    fn bitmap_ink(
        &mut self,
        bitmap: &Bitmap,
        destination: Rect,
        source: Option<Rect>,
        opacity: f32,
        mode: Interpolation,
    ) -> Result<Option<(Rect, Ink)>> {
        self.device().validate(bitmap.device())?;
        self.validate_source(bitmap)?;
        let [w, h] = self.bitmap_size(bitmap);
        let bounds = [0., 0., w, h];
        let raw = source.unwrap_or(bounds);
        let src = intersection(raw, bounds);
        if empty(src) || empty(destination) {
            return Ok(None);
        }
        self.retain_bitmap(bitmap)?;
        let dst = std::array::from_fn(|i| {
            let j = i % 2;
            destination[j]
                + (src[i] - raw[j]) / (raw[j + 2] - raw[j]) * (destination[j + 2] - destination[j])
        });
        let coords = match self.state.units {
            UnitMode::Dips => std::array::from_fn(|i| src[i] * bitmap.dpi()[i % 2] / 96.),
            UnitMode::Pixels => src,
        };
        let mode = mode.paint(bitmap.alpha_mode());
        let ink = Ink {
            source: Some(bitmap.image().clone()),
            mode,
            coords,
            color: [opacity.clamp(0., 1.); 4],
        };
        Ok(Some((dst, ink)))
    }
}

impl RenderTarget {
    pub(super) fn validate_source(&self, bitmap: &Bitmap) -> Result<()> {
        let id = bitmap.storage_id();
        if self.current == Some(id) {
            return Err(Error::BITMAP_BOUND_AS_TARGET);
        }
        if self.writers.iter().any(|w| w.id == id) {
            return Ok(());
        }
        bitmap.readable()
    }
    pub(super) fn retain_bitmap(&mut self, bitmap: &Bitmap) -> Result<()> {
        if self.writers.iter().any(|w| w.id == bitmap.storage_id()) {
            return Ok(());
        }
        if let std::collections::hash_map::Entry::Vacant(entry) =
            self.readers.entry(bitmap.storage_id())
        {
            entry.insert(bitmap.reader()?);
        }
        Ok(())
    }
}

impl Interpolation {
    pub(super) fn paint(self, alpha: AlphaMode) -> u32 {
        match (self, alpha) {
            (Interpolation::Nearest, AlphaMode::Premultiplied | AlphaMode::Straight) => 1,
            (Interpolation::Linear, AlphaMode::Premultiplied | AlphaMode::Straight) => 2,
            (Interpolation::Nearest, AlphaMode::Ignore) => 5,
            (Interpolation::Linear, AlphaMode::Ignore) => 6,
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Projection {
    clip: Rect,
    pub(super) origin: Point,
    size: [u32; 2],
    antialias: Antialias,
}

impl Projection {
    pub(super) fn pack(&self, rect: Rect, radii: Point, m: Matrix, ink: &Ink) -> Option<Quad> {
        if empty(rect) || empty(self.clip) || !rect.into_iter().all(f32::is_finite) {
            return None;
        }
        let inv = m.inverse()?;
        let bounds = intersection(m.bounds(rect), self.clip);
        if empty(bounds) {
            return None;
        }
        let Self {
            clip: _,
            origin,
            size: [w, h],
            antialias,
        } = *self;
        let [a, b, c, d, e, f] = Matrix::translation(origin).then(inv).0;
        let shift = |r: Rect| std::array::from_fn(|i| r[i] - origin[i % 2]);
        let [rx, ry] = std::array::from_fn(|i| radii[i].abs().min((rect[i + 2] - rect[i]) * 0.5));
        Some(Quad {
            bounds: shift(bounds),
            rect,
            clip: shift(self.clip),
            inverse: [a, b, c, d],
            offset_radii: [e, f, rx, ry],
            color: ink.color,
            source: ink.coords,
            params: [
                w as f32,
                h as f32,
                ink.mode as f32,
                if antialias == Antialias::Aliased {
                    0.
                } else {
                    1.
                },
            ],
        })
    }
}
