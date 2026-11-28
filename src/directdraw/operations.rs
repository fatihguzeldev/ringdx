use super::*;
use crate::graphics::{Blit, ColorTransform, Command, PixelData, Present};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LockData {
    pub token: u64,
    pub rect: Rect,
    pub pitch: u32,
    #[serde(with = "serde_bytes")]
    pub bytes: Vec<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum UnlockSelector {
    Token(u64),
    Rect(Option<Rect>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "surface", rename_all = "snake_case")]
pub enum OverlayOrder {
    Front,
    Back,
    Before(Handle),
    After(Handle),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkStatus {
    CanStart,
    Done,
}

impl DirectDraw {
    pub fn lock(
        &mut self,
        graphics: &mut Graphics,
        view: View,
        rect: Option<Rect>,
        flags: u32,
    ) -> std::result::Result<LockData, CallError> {
        use lock_flags as f;
        let version = self.surface_version(view)?;
        if flags & !f::ALL != 0
            || flags & (f::WAIT | f::DO_NOT_WAIT) == f::WAIT | f::DO_NOT_WAIT
            || flags & (f::READ_ONLY | f::WRITE_ONLY) == f::READ_ONLY | f::WRITE_ONLY
        {
            return Err(Error::InvalidParams.into());
        }
        let do_not_wait =
            flags & f::DO_NOT_WAIT != 0 || (version != Version::V7 && flags & f::WAIT == 0);
        let read_only = flags & f::READ_ONLY != 0;
        self.begin_access(
            graphics,
            view.handle,
            rect,
            read_only,
            do_not_wait,
            LeaseKind::Lock,
        )
    }

    fn surface_version(&self, view: View) -> Result<Version> {
        self.surface(view.handle)?;
        match view.interface {
            Interface::Surface(version) => Ok(version),
            _ => Err(Error::InvalidObject),
        }
    }

    fn begin_access(
        &mut self,
        graphics: &mut Graphics,
        handle: Handle,
        rect: Option<Rect>,
        read_only: bool,
        do_not_wait: bool,
        kind: LeaseKind,
    ) -> std::result::Result<LockData, CallError> {
        let surface = self.surface(handle)?;
        let texture = self.unlocked_texture(handle)?.clone();
        if surface.desc.caps2 & caps2::NOT_USER_LOCKABLE != 0 {
            return Err(Error::CantLockSurface.into());
        }
        if surface.desc.format.is_depth() {
            return Err(Error::CantLockSurface.into());
        }
        let whole = rect.is_none();
        let full = texture.desc().rect();
        let rect = rect.unwrap_or(full);
        if !full.contains(rect) {
            return Err(Error::InvalidRect.into());
        }
        if do_not_wait && graphics.texture_busy(&texture) {
            return Err(Error::WasStillDrawing.into());
        }
        let pitch = surface.desc.checked_pitch()?;
        let bpp = surface.desc.format.bytes_per_pixel() as usize;
        let row_bytes = rect.width() as usize * bpp;
        let length =
            usize::try_from(u64::from(pitch) * u64::from(rect.height() - 1) + row_bytes as u64)
                .map_err(|_| Error::OutOfMemory)?;
        let data = graphics
            .pixels(&texture)
            .ok_or_else(|| CallError::NeedsReadback(texture.clone()))?;
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(length)
            .map_err(|_| Error::OutOfMemory)?;
        bytes.resize(length, 0);
        let x_offset = rect.left as usize * bpp;
        for row in 0..rect.height() as usize {
            let source = (rect.top as usize + row) * data.pitch as usize + x_offset;
            let destination = row * pitch as usize;
            bytes[destination..destination + row_bytes]
                .copy_from_slice(&data.bytes[source..source + row_bytes]);
        }
        let token = self.next_lease;
        self.next_lease = self.next_lease.checked_add(1).ok_or(Error::OutOfMemory)?;
        self.leases.insert(
            texture.id(),
            Lease {
                token,
                surface: handle,
                rect,
                whole,
                layout: pitch,
                read_only,
                kind,
            },
        );
        Ok(LockData {
            token,
            rect,
            pitch,
            bytes,
        })
    }

    pub fn unlock(
        &mut self,
        graphics: &mut Graphics,
        view: View,
        selector: UnlockSelector,
        data: Option<PixelData>,
    ) -> Result<()> {
        let version = self.surface_version(view)?;
        let texture = self.surface(view.handle)?.live_texture()?;
        let lease = self
            .leases
            .get(&texture.id())
            .filter(|lease| lease.surface == view.handle && lease.kind == LeaseKind::Lock)
            .ok_or(Error::NotLocked)?;
        let matches = match selector {
            UnlockSelector::Token(token) => !version.uses_extended_desc() && token == lease.token,
            UnlockSelector::Rect(rect) => {
                version.uses_extended_desc()
                    && match rect {
                        None => lease.whole,
                        Some(rect) => !lease.whole && rect == lease.rect,
                    }
            }
        };
        if !matches {
            return Err(Error::InvalidParams);
        }
        self.end_access(graphics, view.handle, data)
    }

    fn end_access(
        &mut self,
        graphics: &mut Graphics,
        handle: Handle,
        data: Option<PixelData>,
    ) -> Result<()> {
        let texture = self.surface(handle)?.live_texture()?.clone();
        let lease = self
            .leases
            .get(&texture.id())
            .filter(|lease| lease.surface == handle)
            .ok_or(Error::NotLocked)?;
        if let Some(data) = data {
            if lease.read_only || data.pitch != lease.layout {
                return Err(Error::InvalidParams);
            }
            graphics.upload(&texture, lease.rect, data)?;
            self.mark_surface_write(handle);
        }
        self.leases.remove(&texture.id());
        Ok(())
    }

    pub fn get_dc(
        &mut self,
        graphics: &mut Graphics,
        handle: Handle,
        dc: u64,
    ) -> std::result::Result<LockData, CallError> {
        if dc == 0
            || self
                .leases
                .values()
                .any(|lease| lease.kind == LeaseKind::Dc(dc))
        {
            return Err(Error::InvalidParams.into());
        }
        let surface = self.surface(handle)?;
        let texture = surface.live_texture()?;
        if self
            .leases
            .get(&texture.id())
            .is_some_and(|lease| matches!(lease.kind, LeaseKind::Dc(_)))
        {
            return Err(Error::DcAlreadyCreated.into());
        }
        if surface.desc.format.is_depth() || surface.desc.caps & caps::WRITE_ONLY != 0 {
            return Err(Error::CantCreateDc.into());
        }
        self.begin_access(graphics, handle, None, false, false, LeaseKind::Dc(dc))
    }

    pub fn surface_from_dc(&mut self, owner: Handle, dc: u64, version: Version) -> Result<View> {
        self.ready_factory(owner)?;
        let handle = self
            .leases
            .values()
            .find(|lease| lease.kind == LeaseKind::Dc(dc))
            .map(|lease| lease.surface)
            .ok_or(Error::NotFound)?;
        if self.surface(handle)?.owner != owner {
            return Err(Error::NotFound);
        }
        self.query_interface(
            handle,
            Interface::Surface(version.factory_surface_version()),
        )
    }

    pub fn release_dc(
        &mut self,
        graphics: &mut Graphics,
        handle: Handle,
        dc: u64,
        data: Option<PixelData>,
    ) -> Result<()> {
        let texture = self.surface(handle)?.live_texture()?;
        if !self
            .leases
            .get(&texture.id())
            .is_some_and(|lease| lease.surface == handle && lease.kind == LeaseKind::Dc(dc))
        {
            return Err(Error::NoDc);
        }
        self.end_access(graphics, handle, data)
    }

    pub fn blit(
        &mut self,
        graphics: &mut Graphics,
        target: Handle,
        target_rect: Option<Rect>,
        source: Option<Handle>,
        source_rect: Option<Rect>,
        fx: BlitEffects,
    ) -> Result<()> {
        let target_texture = self.unlocked_texture(target)?.clone();
        let target_desc = target_texture.desc();
        let target_bounds = target_desc.rect();
        let target_rect = target_rect.unwrap_or(target_bounds);
        if target_rect.is_empty()
            || target_rect.width() > i32::MAX as u32
            || target_rect.height() > i32::MAX as u32
        {
            return Err(Error::InvalidRect);
        }
        let source_texture = source
            .map(|id| self.unlocked_texture(id).cloned())
            .transpose()?;
        let source_rect = match &source_texture {
            Some(texture) => {
                if self
                    .surface(source.expect("source handle accompanies texture"))?
                    .owner
                    != self.surface(target)?.owner
                {
                    return Err(Error::DeviceDoesNotOwnSurface);
                }
                let bounds = texture.desc().rect();
                let rect = source_rect.unwrap_or(bounds);
                if !bounds.contains(rect) {
                    return Err(Error::InvalidRect);
                }
                rect
            }
            None if source_rect.is_some() => return Err(Error::InvalidParams),
            None => Rect::new(0, 0, 1, 1),
        };
        let (rop, fill) = match fx.operation {
            BlitOp::Copy if source_texture.is_some() => (0xcc, None),
            BlitOp::Copy => return Err(Error::InvalidParams),
            BlitOp::Fill(value) if source_texture.is_none() => (0xcc, Some(value)),
            BlitOp::Fill(_) => return Err(Error::InvalidParams),
            BlitOp::Blackness => (0x00, None),
            BlitOp::Whiteness => (0xff, None),
            BlitOp::RasterOp { code, pattern } => {
                if rop_needs_pattern(code) && pattern.is_none()
                    || rop_needs_source(code) && source_texture.is_none()
                {
                    return Err(Error::NoRasterOpHardware);
                }
                (code, pattern)
            }
        };
        if target_desc.format.is_depth()
            || source_texture
                .as_ref()
                .is_some_and(|texture| texture.desc().format.is_depth())
        {
            return Err(Error::NoZBufferHardware);
        }
        if fx.do_not_wait
            && (graphics.texture_busy(&target_texture)
                || source_texture
                    .as_ref()
                    .is_some_and(|texture| graphics.texture_busy(texture)))
        {
            return Err(Error::WasStillDrawing);
        }
        let source_key = self.blit_color_key(
            source,
            ColorKeyKind::SourceBlit,
            fx.source_color_key,
            fx.source_override,
        )?;
        let target_key = self.blit_color_key(
            Some(target),
            ColorKeyKind::DestinationBlit,
            fx.destination_color_key,
            fx.destination_override,
        )?;
        let Some(visible) = target_bounds.intersect(target_rect) else {
            return Ok(());
        };
        let clips = match self.surface(target)?.clipper {
            Some(clipper) => {
                let clipped = self.clip_list(clipper, Some(visible))?;
                if clipped.is_empty() {
                    return Ok(());
                }
                clipped
            }
            None if visible == target_rect => Vec::new(),
            None => return Err(Error::InvalidRect),
        };
        let source_palette = source
            .map(|id| self.surface_palette(id))
            .transpose()?
            .flatten();
        let target_palette = self.surface_palette(target)?;
        graphics.record(Command::Blit(Blit {
            source: source_texture,
            target: target_texture,
            source_rect,
            target_rect,
            clips,
            source_palette,
            target_palette,
            source_key,
            target_key,
            fill,
            rop,
            mirror_x: fx.mirror_x,
            mirror_y: fx.mirror_y,
        }));
        self.mark_surface_write(target);
        Ok(())
    }

    fn blit_color_key(
        &self,
        surface: Option<Handle>,
        kind: ColorKeyKind,
        use_key: bool,
        override_key: Option<ColorKey>,
    ) -> Result<Option<[u32; 2]>> {
        if use_key && override_key.is_some() {
            return Err(Error::InvalidParams);
        }
        let key = match override_key {
            Some(key) => {
                if surface.is_none() {
                    return Err(Error::InvalidParams);
                }
                Some(key.check()?)
            }
            None if use_key => Some(self.color_key(surface.ok_or(Error::InvalidParams)?, kind)?),
            None => None,
        };
        Ok(key.map(key_range))
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "this boundary mirrors the normalized DirectDraw call"
    )]
    pub fn blit_fast(
        &mut self,
        graphics: &mut Graphics,
        target: Handle,
        x: i32,
        y: i32,
        source: Handle,
        source_rect: Option<Rect>,
        flags: u32,
    ) -> Result<()> {
        if self.surface(target)?.clipper.is_some() {
            return Err(Error::CantClip);
        }
        if flags & !(1 | 2 | 0x10 | 0x20) != 0 || flags & (0x10 | 0x20) == (0x10 | 0x20) {
            return Err(Error::InvalidParams);
        }
        let desc = self.surface(source)?.desc;
        let bounds = desc.texture().rect();
        let rect = source_rect.unwrap_or(bounds);
        if !bounds.contains(rect) {
            return Err(Error::InvalidRect);
        }
        let end_x = x
            .checked_add(i32::try_from(rect.width()).map_err(|_| Error::InvalidRect)?)
            .ok_or(Error::InvalidRect)?;
        let end_y = y
            .checked_add(i32::try_from(rect.height()).map_err(|_| Error::InvalidRect)?)
            .ok_or(Error::InvalidRect)?;
        if x < 0 || y < 0 {
            return Err(Error::InvalidRect);
        }
        self.blit(
            graphics,
            target,
            Some(Rect::new(x, y, end_x, end_y)),
            Some(source),
            Some(rect),
            BlitEffects {
                source_color_key: flags & 1 != 0,
                destination_color_key: flags & 2 != 0,
                do_not_wait: flags & 0x20 != 0,
                ..BlitEffects::default()
            },
        )
    }

    pub fn blit_status(
        &self,
        graphics: &Graphics,
        handle: Handle,
        status: WorkStatus,
    ) -> Result<()> {
        let surface = self.surface(handle)?;
        let texture = surface.live_texture()?;
        if status == WorkStatus::CanStart && self.leases.contains_key(&texture.id()) {
            return Err(Error::SurfaceBusy);
        }
        if graphics.texture_busy(texture) {
            Err(Error::WasStillDrawing)
        } else {
            Ok(())
        }
    }

    pub fn flip_status(
        &self,
        graphics: &Graphics,
        handle: Handle,
        status: WorkStatus,
    ) -> Result<()> {
        let front = self.surface(handle)?;
        if front.chain_root != Some(handle) {
            return Err(Error::NotFlippable);
        }
        self.blit_status(graphics, handle, status)?;
        for &back in &front.chain {
            self.blit_status(graphics, back, status)?;
        }
        Ok(())
    }

    /// Notify the display scheduler when another api has written a visible backing.
    pub fn mark_primary_texture(&mut self, texture: &Texture) {
        for &primary in &self.primaries {
            if self
                .surface(primary)
                .is_ok_and(|surface| surface.texture.as_ref() == Some(texture))
            {
                self.pending_presentations.insert(primary);
            }
        }
        for overlay in &self.overlays {
            if self
                .surface(overlay.source)
                .is_ok_and(|surface| surface.texture.as_ref() == Some(texture))
            {
                self.pending_presentations.insert(overlay.target);
            }
        }
    }

    pub(super) fn mark_surface_write(&mut self, handle: Handle) {
        if self
            .surface(handle)
            .is_ok_and(|surface| surface.desc.caps & caps::PRIMARY != 0)
        {
            self.pending_presentations.insert(handle);
        }
        self.pending_presentations.extend(
            self.overlays
                .iter()
                .filter(|overlay| overlay.source == handle)
                .map(|overlay| overlay.target),
        );
    }

    pub(super) fn mark_palette_change(&mut self, palette: Handle) {
        for &primary in &self.primaries {
            if self
                .surface(primary)
                .is_ok_and(|surface| surface.palette == Some(palette))
            {
                self.pending_presentations.insert(primary);
            }
        }
        for overlay in &self.overlays {
            if self
                .surface(overlay.source)
                .is_ok_and(|surface| surface.palette == Some(palette))
            {
                self.pending_presentations.insert(overlay.target);
            }
        }
    }

    fn can_present_pending(&self, handle: Handle) -> bool {
        let Ok(surface) = self.surface(handle) else {
            return false;
        };
        let Ok(texture) = self.unlocked_texture(handle) else {
            return false;
        };
        if !self
            .factory(surface.owner)
            .is_ok_and(|factory| factory.active)
            || self.test_cooperative_level(surface.owner).is_err()
        {
            return false;
        }
        let bounds = texture.desc().rect();
        self.overlays
            .iter()
            .filter(|overlay| overlay.target == handle)
            .all(|overlay| {
                bounds.intersect(overlay.target_rect).is_none()
                    || !matches!(
                        self.unlocked_texture(overlay.source),
                        Err(Error::SurfaceBusy)
                    )
            })
    }

    pub fn has_pending_presentation(&self) -> bool {
        self.pending_presentations
            .iter()
            .any(|&handle| self.can_present_pending(handle))
    }

    /// Encode one pending frame so the host can pace presentation to the browser clock.
    pub fn present_pending(&mut self, graphics: &mut Graphics) -> Result<bool> {
        let next = self
            .pending_presentations
            .iter()
            .find(|&&handle| self.can_present_pending(handle))
            .copied();
        if let Some(handle) = next {
            self.present(graphics, handle)?;
            return Ok(true);
        }
        Ok(false)
    }

    pub fn present(&mut self, graphics: &mut Graphics, handle: Handle) -> Result<()> {
        let surface = self.surface(handle)?;
        if surface.desc.caps & caps::PRIMARY == 0 {
            return Err(Error::InvalidSurfaceType);
        }
        let texture = self.unlocked_texture(handle)?.clone();
        let value = self.presentation(handle, texture)?;
        graphics.record(Command::Present(value));
        self.pending_presentations.remove(&handle);
        Ok(())
    }

    pub fn flip(
        &mut self,
        graphics: &mut Graphics,
        view: View,
        target: Option<Handle>,
        flags: u32,
    ) -> Result<()> {
        let version = self.surface_version(view)?;
        let handle = view.handle;
        let front = self.surface(handle)?;
        if front.chain_root != Some(handle) || front.chain.is_empty() {
            return Err(Error::NotFlippable);
        }
        if self.exclusive != Some(front.owner) {
            return Err(Error::NoExclusiveMode);
        }
        self.test_cooperative_level(front.owner)?;
        let interval = (flags & flip_flags::INTERVAL_MASK) >> flip_flags::INTERVAL_SHIFT;
        if flags & !flip_flags::ALL != 0
            || matches!(interval, 1 | 5..)
            || flags & (flip_flags::WAIT | flip_flags::DO_NOT_WAIT)
                == (flip_flags::WAIT | flip_flags::DO_NOT_WAIT)
            || flags & flip_flags::NO_VSYNC != 0 && interval != 0
        {
            return Err(Error::InvalidParams);
        }
        let mut chain = Vec::with_capacity(1 + front.chain.len());
        chain.push(handle);
        chain.extend_from_slice(&front.chain);
        let mut textures = chain
            .iter()
            .map(|&id| self.unlocked_texture(id).cloned())
            .collect::<Result<Vec<_>>>()?;
        let do_not_wait = flags & flip_flags::DO_NOT_WAIT != 0
            || (version != Version::V7 && flags & flip_flags::WAIT == 0);
        if do_not_wait
            && textures
                .iter()
                .any(|texture| graphics.texture_busy(texture))
        {
            return Err(Error::WasStillDrawing);
        }
        let offset = match target {
            Some(id) => chain
                .iter()
                .skip(1)
                .position(|&candidate| candidate == id)
                .map(|i| i + 1)
                .ok_or(Error::NotAttached)?,
            None => 1,
        };
        textures.rotate_left(offset);
        let present = self.presentation(handle, textures[0].clone())?;
        for (surface, texture) in chain.into_iter().zip(textures) {
            let surface = self.surface_mut(surface)?;
            surface.backing_key = texture.id();
            surface.texture = Some(texture);
            surface.changed();
        }
        graphics.record(Command::Present(present));
        self.pending_presentations.remove(&handle);
        Ok(())
    }

    fn presentation(&self, handle: Handle, texture: Texture) -> Result<Present> {
        let mut overlays = Vec::new();
        for overlay in self
            .overlays
            .iter()
            .filter(|overlay| overlay.target == handle)
        {
            let Some(clip) = texture.desc().rect().intersect(overlay.target_rect) else {
                continue;
            };
            let source = match self.unlocked_texture(overlay.source) {
                Ok(source) => source.clone(),
                Err(Error::SurfaceLost) => continue,
                Err(error) => return Err(error),
            };
            let source_palette = self.surface_palette(overlay.source)?;
            overlays.push(Blit {
                source: Some(source),
                target: texture.clone(),
                source_rect: overlay.source_rect,
                target_rect: overlay.target_rect,
                clips: vec![clip],
                source_palette,
                target_palette: self.surface_palette(handle)?,
                source_key: overlay.source_key.map(key_range),
                target_key: overlay.target_key.map(key_range),
                fill: None,
                rop: 0xcc,
                mirror_x: false,
                mirror_y: false,
            });
        }
        Ok(Present {
            texture,
            palette: self.surface_palette(handle)?,
            overlays,
            gamma: self.presentation_gamma(handle),
            color_transform: self.presentation_color_transform(handle),
        })
    }

    fn gdi_surface_handle(&self, owner: Handle) -> Result<Handle> {
        let front = self
            .surface_handles(owner, caps::PRIMARY)?
            .into_iter()
            .next()
            .ok_or(Error::NotFound)?;
        let surface = self.surface(front)?;
        let id = surface.gdi_texture.ok_or(Error::NotFound)?;
        std::iter::once(front)
            .chain(surface.chain.iter().copied())
            .find(|&handle| {
                self.surface(handle)
                    .ok()
                    .and_then(|surface| surface.texture.as_ref())
                    .is_some_and(|texture| texture.id() == id)
            })
            .ok_or(Error::NotFound)
    }

    pub fn get_gdi_surface(&mut self, owner: Handle, version: Version) -> Result<View> {
        self.query_interface(
            self.gdi_surface_handle(owner)?,
            Interface::Surface(version.factory_surface_version()),
        )
    }

    pub fn flip_to_gdi_surface(
        &mut self,
        graphics: &mut Graphics,
        owner: Handle,
        version: Version,
    ) -> Result<()> {
        let front = self
            .surface_handles(owner, caps::PRIMARY)?
            .into_iter()
            .next()
            .ok_or(Error::NotFound)?;
        let gdi = self.gdi_surface_handle(owner)?;
        if front != gdi {
            self.flip(
                graphics,
                View {
                    handle: front,
                    interface: Interface::Surface(version),
                },
                Some(gdi),
                flip_flags::WAIT,
            )?;
        }
        Ok(())
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "the existing overlay and its destination must be validated together"
    )]
    pub fn update_overlay(
        &mut self,
        source: Handle,
        destination: Option<Handle>,
        source_rect: Option<Rect>,
        target_rect: Option<Rect>,
        source_key: Option<ColorKey>,
        target_key: Option<ColorKey>,
        visible: bool,
    ) -> Result<()> {
        let source_surface = self.surface(source)?;
        if source_surface.desc.caps & caps::OVERLAY == 0 {
            return Err(Error::NotOverlaySurface);
        }
        self.unlocked_texture(source)?;
        let previous = self
            .overlays
            .iter()
            .position(|entry| entry.source == source);
        if !visible {
            if let Some(previous) = previous {
                let target = self.overlays.remove(previous).target;
                self.pending_presentations.insert(target);
            }
            return Ok(());
        }
        let target = destination.ok_or(Error::NoOverlayDestination)?;
        let target_surface = self.surface(target)?;
        let dest_texture = self.unlocked_texture(target)?;
        if source == target
            || target_surface.owner != source_surface.owner
            || target_surface.desc.caps & caps::PRIMARY == 0
        {
            return Err(Error::InvalidSurfaceType);
        }
        let source_bounds = source_surface.desc.texture().rect();
        let source_rect = source_rect.unwrap_or(source_bounds);
        let target_rect = target_rect.unwrap_or(dest_texture.desc().rect());
        if !source_bounds.contains(source_rect)
            || target_rect.is_empty()
            || target_rect.width() > i32::MAX as u32
            || target_rect.height() > i32::MAX as u32
        {
            return Err(Error::InvalidRect);
        }
        if source_key.is_some() && target_key.is_some() {
            return Err(Error::InvalidParams);
        }
        let source_key = source_key.map(ColorKey::check).transpose()?;
        let target_key = target_key.map(ColorKey::check).transpose()?;
        let overlay = Overlay {
            source,
            target,
            source_rect,
            target_rect,
            source_key,
            target_key,
        };
        if let Some(previous) = previous {
            self.pending_presentations
                .insert(self.overlays[previous].target);
            self.overlays[previous] = overlay;
        } else {
            self.overlays.push(overlay);
        }
        self.pending_presentations.insert(target);
        Ok(())
    }

    pub fn overlay_position(&self, source: Handle) -> Result<[i32; 2]> {
        if self.surface(source)?.desc.caps & caps::OVERLAY == 0 {
            return Err(Error::NotOverlaySurface);
        }
        let rect = self
            .overlays
            .iter()
            .find(|entry| entry.source == source)
            .ok_or(Error::OverlayNotVisible)?
            .target_rect;
        Ok([rect.left, rect.top])
    }

    pub fn set_overlay_position(&mut self, source: Handle, x: i32, y: i32) -> Result<()> {
        self.overlay_position(source)?;
        let overlay = self
            .overlays
            .iter_mut()
            .find(|entry| entry.source == source)
            .ok_or(Error::OverlayNotVisible)?;
        let width =
            i32::try_from(overlay.target_rect.width()).map_err(|_| Error::InvalidPosition)?;
        let height =
            i32::try_from(overlay.target_rect.height()).map_err(|_| Error::InvalidPosition)?;
        let right = x.checked_add(width).ok_or(Error::InvalidPosition)?;
        let bottom = y.checked_add(height).ok_or(Error::InvalidPosition)?;
        let rect = Rect::new(x, y, right, bottom);
        if rect != overlay.target_rect {
            overlay.target_rect = rect;
            self.pending_presentations.insert(overlay.target);
        }
        Ok(())
    }

    pub fn update_overlay_order(&mut self, source: Handle, order: OverlayOrder) -> Result<()> {
        let old = self
            .overlays
            .iter()
            .position(|entry| entry.source == source)
            .ok_or(Error::OverlayNotVisible)?;
        let target = self.overlays[old].target;
        let new = match order {
            OverlayOrder::Front => {
                self.overlays
                    .iter()
                    .rposition(|entry| entry.target == target)
                    .ok_or(Error::InvalidObject)?
                    + 1
            }
            OverlayOrder::Back => self
                .overlays
                .iter()
                .position(|entry| entry.target == target)
                .ok_or(Error::InvalidObject)?,
            OverlayOrder::Before(handle) | OverlayOrder::After(handle) => {
                if handle == source {
                    return Err(Error::InvalidParams);
                }
                let index = self
                    .overlays
                    .iter()
                    .position(|entry| entry.source == handle && entry.target == target)
                    .ok_or(Error::OverlayNotVisible)?;
                index + usize::from(matches!(order, OverlayOrder::After(_)))
            }
        };
        let new = new - usize::from(old < new);
        if new != old {
            let overlay = self.overlays.remove(old);
            self.overlays.insert(new, overlay);
            self.pending_presentations.insert(target);
        }
        Ok(())
    }

    pub fn overlay_handles(&self, target: Handle, front_to_back: bool) -> Result<Vec<Handle>> {
        self.surface(target)?;
        let mut handles: Vec<_> = self
            .overlays
            .iter()
            .filter(|entry| entry.target == target)
            .map(|entry| entry.source)
            .collect();
        if front_to_back {
            handles.reverse();
        }
        Ok(handles)
    }

    pub fn view_gamma(&self, surface: Handle) -> Result<Vec<[u16; 3]>> {
        self.require_primary(surface)?;
        Ok(match self.gamma.get(&surface) {
            Some(gamma) => gamma.to_vec(),
            None => identity_gamma().to_vec(),
        })
    }

    pub fn set_gamma(&mut self, surface: Handle, entries: Vec<[u16; 3]>) -> Result<()> {
        self.require_primary(surface)?;
        let values: [[u16; 3]; 256] = entries.try_into().map_err(|_| Error::InvalidParams)?;
        if values == identity_gamma() {
            if self.gamma.remove(&surface).is_some() {
                self.pending_presentations.insert(surface);
            }
        } else if !self.gamma.get(&surface).is_some_and(|old| **old == values) {
            self.gamma.insert(surface, Arc::new(values));
            self.pending_presentations.insert(surface);
        }
        Ok(())
    }

    pub fn color_controls(&self, surface: Handle) -> Result<ColorControls> {
        self.require_primary(surface)?;
        Ok(self.controls.get(&surface).copied().unwrap_or_default())
    }

    pub fn set_color_controls(&mut self, surface: Handle, controls: ColorControls) -> Result<()> {
        self.require_primary(surface)?;
        if !(0..=10_000).contains(&controls.brightness)
            || !(0..=20_000).contains(&controls.contrast)
            || !(1..=500).contains(&controls.gamma)
        {
            return Err(Error::InvalidParams);
        }
        let defaults = ColorControls::default();
        if !(-180..=180).contains(&controls.hue)
            || !(0..=20_000).contains(&controls.saturation)
            || !(0..=10).contains(&controls.sharpness)
        {
            return Err(Error::InvalidParams);
        }
        if controls.sharpness != defaults.sharpness {
            return Err(Error::Unsupported);
        }
        if controls == defaults {
            if self.controls.remove(&surface).is_some() {
                self.pending_presentations.insert(surface);
            }
        } else if self.controls.get(&surface) != Some(&controls) {
            self.controls.insert(surface, controls);
            self.pending_presentations.insert(surface);
        }
        Ok(())
    }

    fn require_primary(&self, surface: Handle) -> Result<()> {
        if self.surface(surface)?.desc.caps & caps::PRIMARY == 0 {
            return Err(Error::InvalidSurfaceType);
        }
        Ok(())
    }

    fn presentation_gamma(&self, surface: Handle) -> Option<crate::graphics::GammaRamp> {
        let raw = self.gamma.get(&surface);
        let Some(controls) = self.controls.get(&surface) else {
            return raw.cloned();
        };
        if controls.gamma == 1 {
            return raw.cloned();
        }
        let inverse_gamma = 1.0 / controls.gamma as f32;
        let entries = std::array::from_fn(|index| {
            let corrected = (index as f32 / 255.0).powf(inverse_gamma);
            if let Some(raw) = raw {
                raw[(corrected * 255.0).round() as usize]
            } else {
                [(corrected * 65_535.0).round() as u16; 3]
            }
        });
        Some(Arc::new(entries))
    }

    fn presentation_color_transform(&self, surface: Handle) -> Option<ColorTransform> {
        let controls = self.controls.get(&surface)?;
        let defaults = ColorControls::default();
        if controls.brightness == defaults.brightness
            && controls.contrast == defaults.contrast
            && controls.hue == 0
            && controls.saturation == defaults.saturation
            && controls.color_enable
        {
            return None;
        }
        let contrast = controls.contrast as f32 / 10_000.0;
        let brightness = (controls.brightness - defaults.brightness) as f32 / 10_000.0;
        let saturation = if controls.color_enable {
            controls.saturation as f32 / 10_000.0
        } else {
            0.0
        };
        let (sin, cos) = (controls.hue as f32).to_radians().sin_cos();
        let luma = [0.299, 0.587, 0.114];
        let mut matrix = [[0.0; 3]; 3];
        for (channel, y) in luma.into_iter().enumerate() {
            // Rotate chroma in y'cbcr and convert each transformed basis vector back to rgb.
            let cb = (u8::from(channel == 2) as f32 - y) / 1.772;
            let cr = (u8::from(channel == 0) as f32 - y) / 1.402;
            let cb_rot = (cb * cos - cr * sin) * saturation;
            let cr_rot = (cb * sin + cr * cos) * saturation;
            let r = y + 1.402 * cr_rot;
            let b = y + 1.772 * cb_rot;
            let g = (y - luma[0] * r - luma[2] * b) / luma[1];
            for (row, value) in [r, g, b].into_iter().enumerate() {
                matrix[row][channel] = value * contrast;
            }
        }
        Some(ColorTransform {
            matrix,
            offset: [(1.0 - contrast) * 0.5 + brightness; 3],
        })
    }
}

fn key_range(key: ColorKey) -> [u32; 2] {
    [key.low, key.high]
}

fn identity_gamma() -> [[u16; 3]; 256] {
    std::array::from_fn(|i| [i as u16 * 257; 3])
}

fn rop_needs_pattern(rop: u8) -> bool {
    rop & 15 != rop >> 4
}
fn rop_needs_source(rop: u8) -> bool {
    rop & 0x33 != (rop >> 2) & 0x33
}
