use super::{state::Member, *};
use crate::graphics::{Clear, Image, PixelFormat, Rect, Renderer};

fn matching_samples(depth: &Image, target: &Image) -> bool {
    let samples = target.sample_count();
    depth.sample_count() == samples
        && (samples == 1 || (depth.width(), depth.height()) == (target.width(), target.height()))
}

fn intersect(a: Rect, b: Rect) -> Option<Rect> {
    let r = Rect {
        left: a.left.max(b.left),
        top: a.top.max(b.top),
        right: a.right.min(b.right),
        bottom: a.bottom.min(b.bottom),
    };
    (r.left < r.right && r.top < r.bottom).then_some(r)
}
impl Device {
    pub fn render_target(&self, index: usize) -> Result<Option<Surface>> {
        Ok(self
            .targets
            .get(index)
            .ok_or(Error::INVALID_CALL)?
            .as_ref()
            .map(|s| s.reference(true)))
    }
    pub fn depth_stencil(&self) -> Option<Surface> {
        self.depth.as_ref().map(|s| s.reference(true))
    }
    pub fn set_render_target(&mut self, index: usize, target: Option<&Surface>) -> Result<()> {
        if index >= self.factory.limits().render_targets as usize
            || self.version == Version::D3d8 && index != 0
            || index == 0 && target.is_none()
        {
            return Err(Error::INVALID_CALL);
        }
        if let Some(s) = target {
            self.validate(s.life())?;
            if !s.usage.contains(Usage::RENDER_TARGET) {
                return Err(Error::INVALID_CALL);
            }
        }
        self.state.replay.clear();
        self.targets[index] = target.map(|s| s.reference(false));
        if index == 0 {
            let s = target.unwrap();
            self.reset_target_view(s.image.width(), s.image.height())
        }
        Ok(())
    }
    pub fn set_depth_stencil(&mut self, depth: Option<&Surface>) -> Result<()> {
        if let Some(d) = depth {
            self.validate(d.life())?;
            if !d.usage.contains(Usage::DEPTH_STENCIL) {
                return Err(Error::INVALID_CALL);
            }
        }
        self.state.replay.clear();
        self.depth = depth.map(|s| s.reference(false));
        Ok(())
    }
    pub fn clear(
        &self,
        r: &mut impl Renderer,
        rects: &[Rect],
        color: Option<[f32; 4]>,
        z: Option<f32>,
        stencil: Option<u8>,
    ) -> Result<()> {
        if !self.rendering_active()? {
            return Ok(());
        }
        self.prepare_9on12(r)?;
        self.check_targets()?;
        if z.is_some_and(|v| !(0.0..=1.0).contains(&v))
            || color.is_some_and(|v| !v.into_iter().all(f32::is_finite))
            || z.is_some() && self.depth.is_none()
            || stencil.is_some()
                && self
                    .depth
                    .as_ref()
                    .is_none_or(|s| s.image.format() != PixelFormat::Z24S8)
            || rects.iter().any(|r| r.left > r.right || r.top > r.bottom)
        {
            return Err(Error::INVALID_CALL);
        }
        let [x, y, w, h] = self.state.viewport;
        let mut clip = Rect {
            left: x,
            top: y,
            right: x + w,
            bottom: y + h,
        };
        if self.state.scalar(Member::Render(174)) != 0 {
            let Some(clipped) = intersect(clip, self.state.scissor) else {
                return Ok(());
            };
            clip = clipped;
        }
        let clipped: Vec<Rect>;
        let regions = if rects.is_empty() {
            std::slice::from_ref(&clip)
        } else {
            clipped = rects.iter().filter_map(|r| intersect(*r, clip)).collect();
            if clipped.is_empty() {
                return Ok(());
            }
            &clipped
        };
        for (i, s) in self
            .targets
            .iter()
            .enumerate()
            .filter_map(|(i, s)| Some((i, s.as_ref()?)))
        {
            if i != 0 && color.is_none() {
                continue;
            }
            r.clear(Clear {
                target: &s.image,
                depth: self.depth.as_ref().filter(|_| i == 0).map(|s| &s.image),
                rects: regions,
                color,
                z: if i == 0 { z } else { None },
                stencil: if i == 0 { stencil } else { None },
            })?;
        }
        Ok(())
    }
    fn reset_target_view(&mut self, w: u32, h: u32) {
        self.set_target_extent(w, h);
        self.state.z_range = [0., 1.];
    }
    pub(super) fn set_target_extent(&mut self, w: u32, h: u32) {
        self.state.viewport = [0, 0, w, h];
        self.state.scissor = Rect {
            left: 0,
            top: 0,
            right: w,
            bottom: h,
        };
    }
    pub(super) fn check_targets(&self) -> Result<()> {
        let first = self.targets[0].as_ref().ok_or(Error::INVALID_CALL)?;
        for (i, target) in self.targets.iter().enumerate() {
            if let Some(s) = target {
                s.life().check_interop()?;
            }
            if let Some(s) = target
                && (s.image.leased()
                    || s.image.width() != first.image.width()
                    || s.image.height() != first.image.height()
                    || s.image.sample_count() != first.image.sample_count()
                    || self.targets[..i]
                        .iter()
                        .flatten()
                        .any(|other| other.id() == s.id()))
            {
                return Err(Error::INVALID_CALL);
            }
        }
        if self.depth.as_ref().is_some_and(|s| {
            s.image.leased()
                || s.image.width() < first.image.width()
                || s.image.height() < first.image.height()
                || !matching_samples(&s.image, &first.image)
        }) {
            return Err(Error::INVALID_CALL);
        }
        Ok(())
    }
    pub fn set_render_target8(
        &mut self,
        color: Option<&Surface>,
        depth: Option<&Surface>,
    ) -> Result<()> {
        if self.version() != Version::D3d8 {
            return Err(Error::INVALID_CALL);
        }
        let target = color
            .or(self.targets[0].as_ref())
            .ok_or(Error::INVALID_CALL)?;
        self.validate(target.life())?;
        if !target.usage.contains(Usage::RENDER_TARGET) {
            return Err(Error::INVALID_CALL);
        }
        let (w, h) = (target.image.width(), target.image.height());
        if let Some(z) = depth {
            self.validate(z.life())?;
            if !z.usage.contains(Usage::DEPTH_STENCIL)
                || z.image.width() < w
                || z.image.height() < h
                || !matching_samples(&z.image, &target.image)
            {
                return Err(Error::INVALID_CALL);
            }
        }
        if let Some(c) = color {
            self.targets[0] = Some(c.reference(false));
        }
        self.depth = depth.map(|s| s.reference(false));
        self.state.replay.clear();
        self.reset_target_view(w, h);
        Ok(())
    }
}
