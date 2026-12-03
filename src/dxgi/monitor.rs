use super::adapter::WeakDevice;
use super::{Adapter, Device, DisplayMode, Error, Result};
use crate::graphics::{BlitCompletion, Image, PixelFormat, PresentOutputRestriction};
use std::{cell::RefCell, rc::Rc};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MonitorTarget {
    AdapterIndex { adapter_luid: u64, index: u32 },
    Window(u64),
    Handle { adapter_luid: u64, handle: u64 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MonitorDesc {
    pub adapter_luid: u64,
    pub handle: u64,
    pub device_name: [u16; 32],
    pub desktop_rect: [i32; 4],
    pub attached_to_desktop: bool,
    pub rotation: u32,
}

pub(crate) struct Monitor {
    pub adapter: Adapter,
    pub handle: u64,
    state: Rc<RefCell<OutputState>>,
}

impl Monitor {
    pub fn with_state(adapter: Adapter, handle: u64, state: Rc<RefCell<OutputState>>) -> Self {
        Self {
            adapter,
            handle,
            state,
        }
    }

    pub fn target(&self) -> MonitorTarget {
        MonitorTarget::Handle {
            adapter_luid: self.adapter.desc().luid,
            handle: self.handle,
        }
    }

    pub fn same_output(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.state, &other.state)
    }

    pub(super) fn output_identity(&self) -> usize {
        Rc::as_ptr(&self.state) as usize
    }

    pub fn is_connected(&self) -> bool {
        !self.state.borrow().retired
    }

    pub(super) fn retirement_notice(&self) -> Option<BlitCompletion> {
        let mut state = self.state.borrow_mut();
        (!state.retired).then(|| state.retirement.get_or_insert_default().clone())
    }

    pub(crate) fn presentation_restriction(&self) -> Option<PresentOutputRestriction> {
        self.retirement_notice()
            .map(|retired| PresentOutputRestriction::new(self.handle, retired))
    }

    pub(super) fn capture_generation(&self) -> Result<BlitCompletion> {
        let mut state = self.state.borrow_mut();
        if state.retired {
            return Err(Error::ACCESS_LOST);
        }
        Ok(state.capture_generation.get_or_insert_default().clone())
    }

    pub async fn wait_for_vblank(&self, tick: BlitCompletion) -> Result<()> {
        let retirement = self
            .retirement_notice()
            .ok_or(Error::NOT_CURRENTLY_AVAILABLE)?;
        tick.wait_or(&retirement).await;
        if retirement.is_complete() {
            Err(Error::NOT_CURRENTLY_AVAILABLE)
        } else {
            Ok(())
        }
    }

    fn check_owner(&self, device: &Device, state: &OutputState) -> Result<()> {
        device.check_live()?;
        if !device.adapter().same_session(&self.adapter) {
            return Err(Error::INVALID_CALL);
        }
        if state.retired
            || state
                .owner()
                .is_some_and(|owner| !owner.same_device(device))
        {
            return Err(Error::NOT_CURRENTLY_AVAILABLE);
        }
        Ok(())
    }

    pub fn take_ownership(&self, device: &Device, process_id: u64) -> Result<()> {
        let mut state = self.state.borrow_mut();
        state.reset_lost();
        if device.adapter().desc().luid != self.adapter.desc().luid {
            return Err(Error::INVALID_CALL);
        }
        self.check_owner(device, &state)?;
        if state
            .explicit
            .or(state.fullscreen)
            .is_some_and(|owner| owner != process_id)
        {
            return Err(Error::NOT_CURRENTLY_AVAILABLE);
        }
        state.owner = Some(device.downgrade());
        state.explicit = Some(process_id);
        Ok(())
    }

    pub fn release_ownership(&self, process_id: u64) {
        let mut state = self.state.borrow_mut();
        if state.explicit != Some(process_id) {
            return;
        }
        state.explicit = None;
        if state.fullscreen.is_none() {
            state.clear_claim();
        }
    }

    pub fn claim_fullscreen(
        self: &Rc<Self>,
        device: &Device,
        process_id: u64,
    ) -> Result<OutputClaim> {
        let mut state = self.state.borrow_mut();
        state.reset_lost();
        self.check_owner(device, &state)?;
        if state.fullscreen.is_some() || state.explicit.is_some_and(|owner| owner != process_id) {
            return Err(Error::NOT_CURRENTLY_AVAILABLE);
        }
        state.owner = Some(device.downgrade());
        state.fullscreen = Some(process_id);
        Ok(OutputClaim {
            monitor: self.clone(),
            device: device.clone(),
            process_id,
        })
    }

    pub fn publish_frame(&self, device: &Device, frame: Option<(&Image, u32)>) {
        let mut state = self.state.borrow_mut();
        if state.fullscreen.is_some()
            && state.owner().is_some_and(|owner| owner.same_device(device))
        {
            state.frame = Some(match frame {
                Some((image, rotation)) => Scanout::Visible(image.clone(), rotation),
                None => Scanout::Masked,
            });
        }
    }

    pub fn frame(&self, device: &Device) -> Result<Scanout> {
        let state = self.state.borrow();
        self.check_owner(device, &state)?;
        if state.fullscreen.is_none() {
            return Err(Error::INVALID_CALL);
        }
        state.frame.clone().ok_or(Error::NOT_CURRENTLY_AVAILABLE)
    }

    pub fn validate_scanout(&self, device: &Device) -> Result<()> {
        let state = self.state.borrow();
        self.check_owner(device, &state)?;
        if state.owner().is_none() {
            return Err(Error::INVALID_CALL);
        }
        Ok(())
    }

    pub fn require_fullscreen(&self) -> Result<()> {
        self.state.borrow().fullscreen_owner().map(|_| ())
    }

    pub fn set_gamma(&self, process_id: u64, gamma: GammaControl) -> Result<()> {
        let mut state = self.state.borrow_mut();
        state.check_fullscreen_process(process_id)?;
        state.gamma = Some(gamma);
        Ok(())
    }

    pub fn read_gamma(&self, process_id: u64, output: &mut [u8]) -> Result<()> {
        let state = self.state.borrow();
        state.check_fullscreen_process(process_id)?;
        if let Some(gamma) = &state.gamma {
            gamma.encode(output);
        } else {
            GammaControl::identity().encode(output);
        }
        Ok(())
    }

    pub fn gamma(&self, device: &Device) -> Option<Rc<[[u16; GAMMA_POINTS]; 3]>> {
        let state = self.state.borrow();
        let owner = state.fullscreen_owner().ok()?;
        owner
            .same_device(device)
            .then(|| state.gamma.as_ref().map(|gamma| gamma.ramp.clone()))
            .flatten()
    }
}

#[derive(Clone)]
pub(crate) enum Scanout {
    Visible(Image, u32),
    Masked,
}

#[derive(Default)]
pub(crate) struct OutputState {
    owner: Option<WeakDevice>,
    explicit: Option<u64>,
    fullscreen: Option<u64>,
    retired: bool,
    retirement: Option<BlitCompletion>,
    capture_generation: Option<BlitCompletion>,
    frame: Option<Scanout>,
    gamma: Option<GammaControl>,
}

impl OutputState {
    pub fn retire(&mut self) -> [Option<BlitCompletion>; 2] {
        self.clear_claim();
        self.retired = true;
        [self.retirement.take(), self.end_capture_generation()]
    }

    pub fn end_capture_generation(&mut self) -> Option<BlitCompletion> {
        self.capture_generation.take()
    }

    fn clear_claim(&mut self) {
        self.owner = None;
        self.explicit = None;
        self.fullscreen = None;
        self.frame = None;
        self.gamma = None;
    }

    fn owner(&self) -> Option<Device> {
        self.owner.as_ref().and_then(WeakDevice::upgrade)
    }

    fn reset_lost(&mut self) {
        if !self.retired
            && self.owner.is_some()
            && self.owner().is_none_or(|owner| owner.check_live().is_err())
        {
            self.clear_claim();
        }
    }

    fn check_fullscreen_process(&self, process_id: u64) -> Result<()> {
        if self.fullscreen != Some(process_id) {
            return Err(Error::INVALID_CALL);
        }
        self.fullscreen_owner().map(|_| ())
    }

    fn fullscreen_owner(&self) -> Result<Device> {
        let owner = self
            .owner()
            .filter(|_| self.fullscreen.is_some())
            .ok_or(Error::INVALID_CALL)?;
        owner.check_live()?;
        Ok(owner)
    }
}

pub(crate) struct OutputClaim {
    monitor: Rc<Monitor>,
    device: Device,
    process_id: u64,
}

impl OutputClaim {
    pub fn is_live(&self) -> bool {
        let state = self.monitor.state.borrow();
        state.fullscreen == Some(self.process_id)
            && state
                .owner()
                .is_some_and(|owner| owner.same_device(&self.device))
            && self.device.check_live().is_ok()
    }
}

impl Drop for OutputClaim {
    fn drop(&mut self) {
        let mut state = self.monitor.state.borrow_mut();
        if state.fullscreen != Some(self.process_id)
            || !state
                .owner()
                .is_some_and(|owner| owner.same_device(&self.device))
        {
            return;
        }
        if state.explicit.is_some() {
            state.fullscreen = None;
            state.frame = None;
            state.gamma = None;
        } else {
            state.clear_claim();
        }
    }
}

pub(crate) const GAMMA_POINTS: usize = 256;
pub(crate) const GAMMA_BYTES: usize = (2 + 1025) * 3 * 4;

pub(crate) struct GammaControl {
    scale: [f32; 3],
    offset: [f32; 3],
    points: [[f32; 3]; GAMMA_POINTS],
    ramp: Rc<[[u16; GAMMA_POINTS]; 3]>,
}

impl GammaControl {
    pub fn decode(bytes: &[u8; GAMMA_BYTES]) -> Result<Self> {
        let mut values = bytes
            .chunks_exact(4)
            .map(|v| f32::from_le_bytes(v.try_into().unwrap()));
        let mut rgb = || std::array::from_fn(|_| values.next().unwrap());
        let scale = rgb();
        let offset = rgb();
        let points = std::array::from_fn(|_| rgb());
        if scale
            .iter()
            .chain(&offset)
            .any(|component| !component.is_finite())
            || points
                .iter()
                .flatten()
                .any(|component| !(0.0..=1.0).contains(component))
        {
            return Err(Error::INVALID_CALL);
        }
        let ramp = Rc::new(std::array::from_fn(|channel| {
            std::array::from_fn(|point| {
                let value =
                    (points[point][channel] * scale[channel] + offset[channel]).clamp(0.0, 1.0);
                (value * 65535.0).round() as u16
            })
        }));
        Ok(Self {
            scale,
            offset,
            points,
            ramp,
        })
    }

    fn identity() -> Self {
        Self {
            scale: [1.0; 3],
            offset: [0.0; 3],
            points: std::array::from_fn(|point| [point as f32 / 255.0; 3]),
            ramp: Rc::new([std::array::from_fn(|point| point as u16 * 257); 3]),
        }
    }

    fn encode(&self, bytes: &mut [u8]) {
        for (slot, value) in bytes.chunks_exact_mut(4).zip(
            self.scale
                .into_iter()
                .chain(self.offset)
                .chain(self.points.iter().flatten().copied()),
        ) {
            slot.copy_from_slice(&value.to_le_bytes());
        }
    }
}

pub(crate) fn matching_modes(
    source: impl IntoIterator<Item = DisplayMode>,
    format: PixelFormat,
    flags: u32,
) -> Result<Vec<DisplayMode>> {
    if flags & !3 != 0 {
        return Err(Error::INVALID_CALL);
    }
    let mut modes: Vec<_> = source
        .into_iter()
        .filter(|mode| {
            mode.format == Some(format)
                && !mode.extent.contains(&0)
                && !mode.refresh.contains(&0)
                && mode.scanline_ordering <= 3
                && mode.scaling <= 2
                && (flags & 1 != 0 || mode.scanline_ordering < 2)
                && (flags & 2 != 0 || mode.scaling != 2)
        })
        .collect();
    modes.sort_by(|a, b| {
        a.extent.cmp(&b.extent).then_with(|| {
            let left = u64::from(a.refresh[0]) * u64::from(b.refresh[1]);
            let right = u64::from(b.refresh[0]) * u64::from(a.refresh[1]);
            left.cmp(&right)
        })
    });
    modes.dedup_by(|a, b| {
        a.extent == b.extent
            && u64::from(a.refresh[0]) * u64::from(b.refresh[1])
                == u64::from(b.refresh[0]) * u64::from(a.refresh[1])
    });
    Ok(modes)
}

pub(crate) fn closest_mode(
    source: Vec<DisplayMode>,
    input: DisplayMode,
    current: DisplayMode,
) -> Result<DisplayMode> {
    if input.extent.contains(&0) && input.extent != [0; 2]
        || input.refresh.contains(&0) && input.refresh != [0; 2]
        || input.scanline_ordering > 3
        || input.scaling > 2
    {
        return Err(Error::INVALID_CALL);
    }
    let extent = if input.extent == [0; 2] {
        current.extent
    } else {
        input.extent
    };
    let refresh = if input.refresh == [0; 2] {
        current.refresh
    } else {
        input.refresh
    };
    let score = |mode: &DisplayMode| {
        let delta = u64::from(mode.extent[0].abs_diff(extent[0]))
            + u64::from(mode.extent[1].abs_diff(extent[1]));
        let [numerator, denominator] = mode.refresh.map(u128::from);
        let [wanted_numerator, wanted_denominator] = refresh.map(u128::from);
        let error = (numerator * wanted_denominator).abs_diff(wanted_numerator * denominator);
        (delta, error, denominator)
    };
    let format = input.format.ok_or(Error::INVALID_CALL)?;
    let compatible = source.into_iter().filter(|mode| {
        (input.scanline_ordering == 0 || mode.scanline_ordering == input.scanline_ordering)
            && (input.scaling == 0 || mode.scaling == input.scaling)
    });
    matching_modes(compatible, format, 3)?
        .into_iter()
        .min_by(|a, b| {
            let a = score(a);
            let b = score(b);
            a.0.cmp(&b.0).then_with(|| (a.1 * b.2).cmp(&(b.1 * a.2)))
        })
        .ok_or(Error::NOT_FOUND)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_refresh_and_scanline_requirements_resolve_before_deduplication() {
        let current = DisplayMode {
            extent: [1920, 1080],
            refresh: [60, 1],
            format: Some(PixelFormat::Argb8888),
            scanline_ordering: 1,
            scaling: 1,
        };
        let max = u32::MAX;
        let near = DisplayMode {
            refresh: [max - 2, max - 1],
            scanline_ordering: 2,
            ..current
        };
        let far = DisplayMode {
            refresh: [max - 3, max - 2],
            scanline_ordering: 2,
            ..current
        };
        let duplicate = DisplayMode {
            scanline_ordering: 1,
            ..near
        };
        let request = DisplayMode {
            refresh: [max - 1, max],
            scanline_ordering: 2,
            ..current
        };
        assert_eq!(
            closest_mode(vec![duplicate, far, near], request, current).unwrap(),
            near
        );
        assert_eq!(
            matching_modes([duplicate, far, near], PixelFormat::Argb8888, 0).unwrap(),
            [duplicate]
        );
    }
}
