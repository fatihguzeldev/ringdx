use super::{
    Device, DeviceLimits, Error, PresentationParameters, Result, Version, abi::DisplayModeEx,
};
use crate::{
    directdraw::{DisplayMode, DisplaySession},
    graphics::PixelFormat,
};
use std::rc::Rc;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SdkProfile {
    D3d8,
    D3d81,
    D3d9,
    D3d9Ex,
}
impl SdkProfile {
    pub fn version(self) -> Version {
        match self {
            Self::D3d8 | Self::D3d81 => Version::D3d8,
            Self::D3d9 => Version::D3d9,
            Self::D3d9Ex => Version::D3d9Ex,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DeviceCreation {
    pub adapter: u32,
    pub device_type: u32,
    pub focus_window: u64,
    pub behavior: u32,
}

struct FactoryInner {
    queues: Option<Vec<Option<crate::direct3d::d3d12::CommandQueue>>>,
    profile: SdkProfile,
    displays: DisplaySession,
    limits: DeviceLimits,
    loss: Option<crate::graphics::DeviceLoss>,
}
#[derive(Clone)]
pub struct Factory(Rc<FactoryInner>);

/// Host adapter inventory and the device that will execute calls on it.
pub struct AdapterContext {
    displays: DisplaySession,
    limits: DeviceLimits,
    loss: Option<crate::graphics::DeviceLoss>,
}
impl AdapterContext {
    pub fn for_renderer(
        displays: DisplaySession,
        renderer: &impl crate::graphics::Renderer,
    ) -> Self {
        Self {
            displays,
            limits: renderer.device_limits(),
            loss: renderer.device_loss(),
        }
    }
    fn factory(self, profile: SdkProfile) -> Factory {
        Factory::with_backend(profile, self.displays, self.limits, self.loss)
    }
}
impl From<DisplaySession> for AdapterContext {
    fn from(displays: DisplaySession) -> Self {
        Self {
            displays,
            limits: DeviceLimits::default(),
            loss: None,
        }
    }
}
pub fn direct3d_create8(
    sdk_version: u32,
    installed: SdkProfile,
    adapter: impl Into<AdapterContext>,
) -> Option<Factory> {
    match (sdk_version, installed) {
        (120, SdkProfile::D3d8 | SdkProfile::D3d81) | (220, SdkProfile::D3d81) => {
            Some(adapter.into().factory(installed))
        }
        _ => None,
    }
}
pub fn direct3d_create9(sdk_version: u32, adapter: impl Into<AdapterContext>) -> Option<Factory> {
    (sdk_version == 32).then(|| adapter.into().factory(SdkProfile::D3d9))
}
pub fn direct3d_create9ex(sdk_version: u32, adapter: impl Into<AdapterContext>) -> Result<Factory> {
    if sdk_version != 32 {
        return Err(Error::NOT_AVAILABLE);
    }
    Ok(adapter.into().factory(SdkProfile::D3d9Ex))
}
impl Factory {
    pub fn new(version: Version) -> Self {
        let profile = match version {
            Version::D3d8 => SdkProfile::D3d8,
            Version::D3d9 => SdkProfile::D3d9,
            Version::D3d9Ex => SdkProfile::D3d9Ex,
        };
        Self::with_display(profile, DisplaySession::default())
    }
    pub fn with_display(profile: SdkProfile, displays: DisplaySession) -> Self {
        Self::with_limits(profile, displays, DeviceLimits::default())
    }
    pub fn for_renderer(
        profile: SdkProfile,
        displays: DisplaySession,
        renderer: &impl crate::graphics::Renderer,
    ) -> Self {
        AdapterContext::for_renderer(displays, renderer).factory(profile)
    }
    pub fn with_limits(
        profile: SdkProfile,
        displays: DisplaySession,
        limits: DeviceLimits,
    ) -> Self {
        Self::with_backend(profile, displays, limits, None)
    }
    fn with_backend(
        profile: SdkProfile,
        displays: DisplaySession,
        mut limits: DeviceLimits,
        loss: Option<crate::graphics::DeviceLoss>,
    ) -> Self {
        limits.render_targets = limits
            .render_targets
            .min(if profile.version() == Version::D3d8 {
                1
            } else {
                4
            });
        limits.streams = limits.streams.min(16);
        Self(Rc::new(FactoryInner {
            queues: None,
            profile,
            displays,
            limits,
            loss,
        }))
    }
    pub(super) fn backend_loss(&self) -> Option<crate::graphics::DeviceLoss> {
        self.0.loss.clone()
    }
    pub fn limits(&self) -> DeviceLimits {
        self.0.limits
    }
    pub fn sdk_profile(&self) -> SdkProfile {
        self.0.profile
    }
    pub fn version(&self) -> Version {
        self.sdk_profile().version()
    }
    pub fn same_object(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
    pub fn supports_interface(&self, requested: Version) -> bool {
        self.version() == requested
            || self.version() == Version::D3d9Ex && requested == Version::D3d9
    }
    pub(super) fn with_queues(
        mut self,
        queues: Vec<Option<crate::direct3d::d3d12::CommandQueue>>,
    ) -> Result<Self> {
        Rc::get_mut(&mut self.0).ok_or(Error::INVALID_CALL)?.queues = Some(queues);
        Ok(self)
    }
    pub(super) fn queue12(
        &self,
        ordinal: u32,
        process: u64,
    ) -> Result<Option<crate::direct3d::d3d12::CommandQueue>> {
        let Some(queues) = &self.0.queues else {
            return Ok(None);
        };
        let queue = queues.get(ordinal as usize).ok_or(Error::INVALID_CALL)?;
        if let Some(q) = queue {
            if q.device().process() != process {
                return Err(Error::INVALID_CALL);
            }
            q.device().check_live().map_err(|_| Error::NOT_AVAILABLE)?;
        }
        Ok(queue.clone())
    }
    pub fn adapter_count(&self) -> u32 {
        self.0.queues.as_ref().map_or_else(
            || self.0.displays.output_count(),
            |queues| queues.len() as u32,
        )
    }
    pub fn adapter_guid(&self, adapter: u32) -> Result<[u8; 16]> {
        self.0
            .displays
            .with_output(adapter, |o| o.guid)
            .ok_or(Error::INVALID_CALL)
    }
    pub fn adapter_luid(&self, adapter: u32) -> Result<u64> {
        if self.version() != Version::D3d9Ex {
            return Err(Error::INVALID_CALL);
        }
        self.logical_luid(adapter)
    }
    pub(super) fn logical_luid(&self, adapter: u32) -> Result<u64> {
        if adapter >= self.adapter_count() {
            return Err(Error::INVALID_CALL);
        }
        // Attached outputs are append-only in this logical display session.
        Ok(u64::from(adapter) + 1)
    }
    pub fn adapter_monitor(&self, adapter: u32) -> Option<u64> {
        self.0
            .displays
            .with_output(adapter, |o| o.monitor)
            .flatten()
    }
    pub fn display_mode(&self, adapter: u32) -> Result<DisplayModeEx> {
        self.0
            .displays
            .with_output(adapter, |o| to_d3d(o.current))
            .ok_or(Error::INVALID_CALL)
    }
    pub fn adapter_mode_count(&self, adapter: u32, format: Option<PixelFormat>) -> u32 {
        if format.is_none() != (self.version() == Version::D3d8) {
            return 0;
        }
        self.0
            .displays
            .with_output(adapter, |o| modes(o.modes, format).count() as u32)
            .unwrap_or(0)
    }
    pub fn enum_adapter_mode(
        &self,
        adapter: u32,
        format: Option<PixelFormat>,
        index: u32,
    ) -> Result<DisplayModeEx> {
        if format.is_none() != (self.version() == Version::D3d8) {
            return Err(Error::INVALID_CALL);
        }
        self.0
            .displays
            .with_output(adapter, |o| modes(o.modes, format).nth(index as usize))
            .flatten()
            .ok_or(Error::INVALID_CALL)
    }
    pub fn adapter_identifier(&self, adapter: u32, flags: u32, out: &mut [u8]) -> Result<()> {
        // D3DADAPTER_IDENTIFIER8 and 9 have no handles or pointers. The 9 layout adds DeviceName[32].
        let eight = self.version() == Version::D3d8;
        if flags & !2 != 0 {
            return Err(Error::INVALID_CALL);
        }
        let version_at = if eight { 1024 } else { 1056 };
        // Native trailing padding is owned by the caller.
        let span = out.get_mut(..version_at + 44).ok_or(Error::INVALID_CALL)?;
        self.0
            .displays
            .with_output(adapter, |o| {
                span.fill(0);
                let set = |out: &mut [u8], s: &str| {
                    let n = s.len().min(out.len() - 1);
                    out[..n].copy_from_slice(&s.as_bytes()[..n]);
                };
                set(&mut span[..512], "ringdx");
                set(&mut span[512..1024], o.description);
                if !eight {
                    set(&mut span[1024..1056], o.name);
                }
                span[version_at + 24..version_at + 40].copy_from_slice(&o.guid);
            })
            .ok_or(Error::INVALID_CALL)
    }
    pub fn create_device(
        &self,
        thread: u64,
        process: u64,
        params: PresentationParameters,
    ) -> Result<Device> {
        // Already-decoded fixture/host path. The full factory call checks the guest window and flags.
        let creation = DeviceCreation {
            adapter: 0,
            device_type: 1,
            focus_window: params.window,
            behavior: 0x40,
        };
        Device::new(self.clone(), creation, thread, process, params, None)
    }
    pub fn create_device_on(
        &self,
        thread: u64,
        process: u64,
        creation: DeviceCreation,
        params: PresentationParameters,
        fullscreen: Option<DisplayModeEx>,
    ) -> Result<Device> {
        let flags = creation.behavior;
        if creation.adapter >= self.adapter_count()
            || creation.focus_window == 0 && (!params.windowed || params.window == 0)
            || !matches!(flags & 0xe0, 0x20 | 0x40 | 0x80)
            || flags & 0x10 != 0 && flags & 0x40 == 0
            || flags
                & !(if self.version() == Version::D3d8 {
                    0xf6
                } else {
                    0x1000_eff6
                })
                != 0
            || fullscreen.is_some() && (self.version() != Version::D3d9Ex || params.windowed)
        {
            return Err(Error::INVALID_CALL);
        }
        if creation.device_type != 1 || flags & (0x200 | 0x10) != 0 {
            return Err(Error::NOT_AVAILABLE);
        }
        Device::new(self.clone(), creation, thread, process, params, fullscreen)
    }
    pub(super) fn output_owner(
        &self,
        creation: DeviceCreation,
    ) -> Result<crate::directdraw::OutputOwner> {
        self.0
            .displays
            .output_owner(
                creation.adapter,
                Rc::as_ptr(&self.0) as usize,
                creation.focus_window,
            )
            .map_err(super::device::mode_error)
    }
    pub(super) fn fullscreen_mode(
        &self,
        adapter: u32,
        params: PresentationParameters,
        fullscreen: Option<DisplayModeEx>,
    ) -> Result<Option<DisplayMode>> {
        if fullscreen.is_some() && (self.version() != Version::D3d9Ex || params.windowed) {
            return Err(Error::INVALID_CALL);
        }
        if params.windowed {
            return Ok(None);
        }
        self.0
            .displays
            .with_output(adapter, |o| {
                o.modes.iter().copied().find(|mode| {
                    let m = to_d3d(*mode);
                    m.format != PixelFormat::Index8
                        && m.width == params.width
                        && m.height == params.height
                        && compatible_back_buffer(m.format, params.format)
                        && (params.refresh_hz == 0 || m.refresh_hz == params.refresh_hz)
                        && fullscreen.is_none_or(|f| {
                            f.width == m.width
                                && f.height == m.height
                                && f.format == m.format
                                && (f.refresh_hz == 0 || f.refresh_hz == m.refresh_hz)
                                && f.scanline_ordering <= 1
                        })
                })
            })
            .flatten()
            .map(Some)
            .ok_or(Error::NOT_AVAILABLE)
    }
}

fn to_d3d(mode: DisplayMode) -> DisplayModeEx {
    let format = match mode.bits {
        8 => PixelFormat::Index8,
        16 => PixelFormat::Rgb565,
        _ => PixelFormat::Xrgb8888,
    };
    DisplayModeEx {
        width: mode.width,
        height: mode.height,
        refresh_hz: mode.refresh,
        format,
        scanline_ordering: 1,
    }
}
fn modes(
    entries: &[DisplayMode],
    format: Option<PixelFormat>,
) -> impl Iterator<Item = DisplayModeEx> + '_ {
    entries
        .iter()
        .copied()
        .map(to_d3d)
        .filter(move |m| m.format != PixelFormat::Index8 && format.is_none_or(|f| f == m.format))
}
fn compatible_back_buffer(display: PixelFormat, back: PixelFormat) -> bool {
    display == back || display == PixelFormat::Xrgb8888 && back == PixelFormat::Argb8888
}
impl Device {
    pub fn factory(&self) -> Factory {
        self.factory.clone()
    }
    pub fn sdk_profile(&self) -> SdkProfile {
        self.factory.sdk_profile()
    }
    pub fn creation_parameters(&self) -> DeviceCreation {
        self.creation
    }
    pub fn supports_interface(&self, requested: Version) -> bool {
        self.factory.supports_interface(requested)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn devices_retain_the_factory_output_and_installed_runtime() {
        let session = DisplaySession::default();
        assert!(direct3d_create8(220, SdkProfile::D3d8, session.clone()).is_none());
        let old = direct3d_create8(120, SdkProfile::D3d81, session.clone()).unwrap();
        assert!(old.adapter_mode_count(0, None) > 0);
        let base = direct3d_create9(32, session.clone()).unwrap();
        let ex = direct3d_create9ex(32, session).unwrap();
        assert!(ex.supports_interface(Version::D3d9));
        assert!(!base.supports_interface(Version::D3d9Ex));
        let mode = ex
            .enum_adapter_mode(0, Some(PixelFormat::Rgb565), 0)
            .unwrap();
        assert_eq!(mode.format, PixelFormat::Rgb565);
        let params = PresentationParameters::windowed(4, 4, PixelFormat::Xrgb8888);
        let creation = DeviceCreation {
            adapter: 0,
            device_type: 1,
            behavior: 0x20,
            focus_window: 1,
        };
        let device = old
            .create_device_on(10, 20, creation, params, None)
            .unwrap();
        assert!(device.factory().same_object(&old));
        assert_eq!(device.sdk_profile(), SdkProfile::D3d81);
        assert!(
            old.create_device_on(
                10,
                20,
                DeviceCreation {
                    behavior: 0x60,
                    ..creation
                },
                params,
                None
            )
            .is_err()
        );
        assert!(
            ex.create_device_on(10, 20, creation, params, Some(mode))
                .is_err()
        );
    }
}

#[cfg(test)]
mod fullscreen_tests {
    use super::*;
    #[test]
    fn exclusive_group_requires_same_factory_and_focus_on_distinct_outputs() {
        let base = DisplayMode::new(64, 48, 32, 60);
        let large = DisplayMode::new(80, 60, 32, 60);
        let modes = vec![base, large];
        let mut displays = DisplaySession::with_modes(base, modes.clone(), 1 << 20).unwrap();
        displays
            .add_attached_display([5; 16], 99, base, modes, 1 << 20)
            .unwrap();
        let factory = direct3d_create9(32, displays.clone()).unwrap();
        let other = direct3d_create9(32, displays).unwrap();
        let args = DeviceCreation {
            adapter: 0,
            device_type: 1,
            focus_window: 11,
            behavior: 0x40,
        };
        let mut window = PresentationParameters::windowed(80, 60, PixelFormat::Xrgb8888);
        window.window = 11;
        let mut full = window;
        full.windowed = false;
        let mut competitor = other.create_device_on(1, 2, args, window, None).unwrap();
        let first = factory.create_device_on(1, 1, args, full, None).unwrap();
        let second_args = DeviceCreation { adapter: 1, ..args };
        assert_eq!(competitor.test_cooperative_level(), Err(Error::DEVICE_LOST));
        assert_eq!(competitor.reset(1, window), Err(Error::DEVICE_LOST));
        assert_eq!(
            factory
                .create_device_on(
                    1,
                    1,
                    DeviceCreation {
                        focus_window: 12,
                        ..second_args
                    },
                    full,
                    None
                )
                .err(),
            Some(Error::DEVICE_LOST)
        );
        assert_eq!(
            other.create_device_on(1, 2, second_args, full, None).err(),
            Some(Error::DEVICE_LOST)
        );
        let second = factory
            .create_device_on(1, 1, second_args, full, None)
            .unwrap();
        assert_eq!(factory.display_mode(1).unwrap().width, large.width);
        drop(first);
        assert_eq!(factory.display_mode(0).unwrap().width, base.width);
        assert_eq!(competitor.test_cooperative_level(), Err(Error::DEVICE_LOST));
        drop(second);
        assert_eq!(
            competitor.test_cooperative_level(),
            Err(Error::DEVICE_NOT_RESET)
        );
        competitor.reset(1, window).unwrap();
        assert_eq!(competitor.test_cooperative_level(), Ok(()));
    }
}
