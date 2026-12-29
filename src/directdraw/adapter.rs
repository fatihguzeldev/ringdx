use super::{DirectDraw, DisplayMode, Error, Factory, Version, display};
use crate::graphics::VideoMemory;
use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
};

/// GUID fields in native little-endian byte order.
pub const IID_DIRECTDRAW7: [u8; 16] = [
    0xc0, 0x5e, 0xe6, 0x15, 0x9c, 0x3b, 0xd2, 0x11, 0xb9, 0x2f, 0x00, 0x60, 0x97, 0x97, 0xea, 0x5b,
];
const PRIMARY_GUID: [u8; 16] = [
    0x17, 0x84, 0xa9, 0xce, 0x77, 0x9c, 0x1a, 0x43, 0x98, 0x02, 0x55, 0xfc, 0x70, 0x87, 0xd5, 0x01,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AdapterSelector {
    Default,
    HardwareOnly,
    EmulationOnly,
    Guid([u8; 16]),
}
impl AdapterSelector {
    pub fn decode(
        pointer: u64,
        read_guid: impl FnOnce(u64) -> Result<[u8; 16], Error>,
    ) -> Result<Self, Error> {
        match pointer {
            0 => Ok(Self::Default),
            1 => Ok(Self::HardwareOnly),
            2 => Ok(Self::EmulationOnly),
            p => read_guid(p).map(Self::Guid),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Enumeration {
    Legacy,
    Extended(u32),
}

pub struct EnumeratedAdapter<T> {
    pub guid: Option<[u8; 16]>,
    pub description: Vec<T>,
    pub name: Vec<T>,
    pub monitor: Option<u64>,
}

/// One guest display session. Independent DirectDraw factories share each
/// selected adapter's modes, exclusive ownership and video-memory pool.
#[derive(Clone)]
pub struct DisplaySession {
    pub(super) debug7: bool,
    adapters: Rc<RefCell<Vec<Rc<Adapter>>>>,
    fullscreen: super::fullscreen::Fullscreen,
}
pub(super) struct Adapter {
    guid: [u8; 16],
    name: String,
    description: String,
    monitor: Option<u64>,
    pub(super) mode: Cell<DisplayMode>,
    pub(super) mode_generation: Cell<u64>,
    pub(super) default_mode: DisplayMode,
    pub(super) modes: Vec<DisplayMode>,
    pub(super) memory: VideoMemory,
    pub(super) exclusive_owner: Cell<Option<u64>>,
    pub(super) factories: RefCell<Vec<Weak<Factory>>>,
    pub(super) primaries: RefCell<Vec<Weak<super::surface::Record>>>,
}
impl Adapter {
    fn new(
        guid: [u8; 16],
        ordinal: usize,
        monitor: Option<u64>,
        default_mode: DisplayMode,
        mut modes: Vec<DisplayMode>,
        budget: u64,
    ) -> Result<Self, Error> {
        if !modes.contains(&default_mode) || modes.iter().any(|mode| !mode.valid()) {
            return Err(Error::InvalidMode);
        }
        modes.sort_by_key(|m| {
            (
                u64::from(m.width) * u64::from(m.height),
                m.width,
                m.height,
                m.bits,
                m.refresh,
            )
        });
        modes.dedup();
        Ok(Self {
            guid,
            name: format!(r"\\.\DISPLAY{ordinal}"),
            description: format!("RingDX display {ordinal}"),
            monitor,
            mode: Cell::new(default_mode),
            mode_generation: Cell::new(0),
            default_mode,
            modes,
            memory: VideoMemory::new(budget),
            exclusive_owner: Cell::new(None),
            factories: RefCell::default(),
            primaries: RefCell::default(),
        })
    }
    pub(super) fn live_factories(&self) -> Vec<DirectDraw> {
        let mut live = Vec::new();
        self.factories.borrow_mut().retain(|weak| {
            let Some(inner) = weak.upgrade() else {
                return false;
            };
            live.push(DirectDraw {
                inner,
                version: Version::V7,
            });
            true
        });
        live
    }
}
impl Default for DisplaySession {
    fn default() -> Self {
        Self::with_modes(
            DisplayMode::new(640, 480, 32, 60),
            display::default_modes(),
            256 * 1024 * 1024,
        )
        .expect("valid built-in DirectDraw modes")
    }
}
/// Read-only adapter inventory shared with the later Direct3D factories.
pub(crate) struct OutputInfo<'a> {
    pub guid: [u8; 16],
    pub name: &'a str,
    pub description: &'a str,
    pub monitor: Option<u64>,
    pub current: DisplayMode,
    pub modes: &'a [DisplayMode],
}

impl DisplaySession {
    pub(crate) fn output_owner(
        &self,
        ordinal: u32,
        factory: usize,
        focus: u64,
    ) -> Result<super::OutputOwner, Error> {
        let adapter = self
            .adapters
            .borrow()
            .get(ordinal as usize)
            .cloned()
            .ok_or(Error::InvalidAdapter)?;
        self.fullscreen.device(adapter, factory, focus)
    }
    pub(crate) fn output_count(&self) -> u32 {
        self.adapters.borrow().len() as u32
    }
    pub(crate) fn with_output<T>(
        &self,
        ordinal: u32,
        read: impl FnOnce(OutputInfo<'_>) -> T,
    ) -> Option<T> {
        let adapters = self.adapters.borrow();
        let adapter = adapters.get(ordinal as usize)?;
        Some(read(OutputInfo {
            guid: adapter.guid,
            name: &adapter.name,
            description: &adapter.description,
            monitor: adapter.monitor,
            current: adapter.mode.get(),
            modes: &adapter.modes,
        }))
    }
    pub fn with_modes(
        default_mode: DisplayMode,
        modes: Vec<DisplayMode>,
        budget: u64,
    ) -> Result<Self, Error> {
        Ok(Self {
            fullscreen: Default::default(),
            debug7: false,
            adapters: Rc::new(RefCell::new(vec![Rc::new(Adapter::new(
                PRIMARY_GUID,
                1,
                None,
                default_mode,
                modes,
                budget,
            )?)])),
        })
    }
    pub fn add_attached_display(
        &mut self,
        guid: [u8; 16],
        monitor: u64,
        default_mode: DisplayMode,
        modes: Vec<DisplayMode>,
        budget: u64,
    ) -> Result<(), Error> {
        let mut adapters = self.adapters.borrow_mut();
        if monitor == 0
            || guid == [0; 16]
            || adapters
                .iter()
                .any(|a| a.guid == guid || a.monitor == Some(monitor))
        {
            return Err(Error::InvalidParams);
        }
        let adapter = Adapter::new(
            guid,
            adapters.len() + 1,
            Some(monitor),
            default_mode,
            modes,
            budget,
        )?;
        adapters.push(Rc::new(adapter));
        Ok(())
    }
    /// Select the DirectX 7 debug runtime for subsequently created DX7
    /// factories. Retail is the default, independent of Rust build flags.
    pub fn with_debug_runtime7(mut self) -> Self {
        self.debug7 = true;
        self
    }
    fn open(
        &self,
        selector: AdapterSelector,
        version: Version,
        outer: u64,
    ) -> Result<DirectDraw, Error> {
        if outer != 0 {
            return Err(Error::NoAggregation);
        }
        Ok(DirectDraw::on_adapter_with_id(
            version,
            self.select(selector)?,
            super::next_id(),
            self.debug7,
        ))
    }
    pub(super) fn select(&self, selector: AdapterSelector) -> Result<Rc<Adapter>, Error> {
        let adapters = self.adapters.borrow();
        let a = match selector {
            AdapterSelector::Default => &adapters[0],
            AdapterSelector::Guid(guid) => adapters
                .iter()
                .find(|a| a.guid == guid)
                .ok_or(Error::InvalidAdapter)?,
            // This provider requires both WebGPU and native pixel emulation.
            AdapterSelector::HardwareOnly => return Err(Error::NoDirectDrawHardware),
            AdapterSelector::EmulationOnly => return Err(Error::NoEmulation),
        };
        Ok(a.clone())
    }
    /// Decoded DirectDrawCreate.
    pub fn create(&self, selector: AdapterSelector, outer: u64) -> Result<DirectDraw, Error> {
        self.open(selector, Version::V1, outer)
    }
    /// Decoded DirectDrawCreateEx.
    pub fn create_ex(
        &self,
        selector: AdapterSelector,
        iid: [u8; 16],
        outer: u64,
    ) -> Result<DirectDraw, Error> {
        if iid != IID_DIRECTDRAW7 {
            return Err(Error::InvalidParams);
        }
        self.open(selector, Version::V7, outer)
    }
    pub fn enumerate_a(
        &self,
        scope: Enumeration,
        visit: impl FnMut(EnumeratedAdapter<u8>) -> bool,
    ) -> Result<(), Error> {
        self.enumerate(scope, |s| s.bytes().chain([0]).collect(), visit)
    }
    pub fn enumerate_w(
        &self,
        scope: Enumeration,
        visit: impl FnMut(EnumeratedAdapter<u16>) -> bool,
    ) -> Result<(), Error> {
        self.enumerate(scope, |s| s.encode_utf16().chain([0]).collect(), visit)
    }
    fn enumerate<T>(
        &self,
        scope: Enumeration,
        encode: impl Fn(&str) -> Vec<T>,
        mut visit: impl FnMut(EnumeratedAdapter<T>) -> bool,
    ) -> Result<(), Error> {
        let flags = match scope {
            Enumeration::Legacy => 4, // primary plus any nondisplay accelerator
            Enumeration::Extended(f) if f & !7 == 0 => f,
            _ => return Err(Error::InvalidParams),
        };
        let adapters = self.adapters.borrow().clone();
        for (n, a) in adapters.iter().enumerate() {
            if n != 0 && flags & 1 == 0 {
                continue;
            }
            if !visit(EnumeratedAdapter {
                guid: (n != 0).then_some(a.guid),
                name: encode(&a.name),
                description: encode(&a.description),
                monitor: a.monitor,
            }) {
                break;
            }
        }
        Ok(())
    }
    pub(super) fn primary(&self) -> Rc<Adapter> {
        self.adapters.borrow()[0].clone()
    }
}
impl DirectDraw {
    /// Decode DDSCAPS/DDSCAPS2 and publish either or both DWORD outputs.
    pub fn get_available_vid_mem(
        &self,
        caps: &[u8],
        total: Option<&mut u32>,
        free: Option<&mut u32>,
    ) -> Result<(), Error> {
        if self.version == Version::V1 {
            return Err(Error::Unsupported);
        }
        let extended = self.version >= Version::V4;
        let size = if extended { 16 } else { 4 };
        if caps.len() < size || total.is_none() && free.is_none() {
            return Err(Error::InvalidParams);
        }
        let flags = u32::from_le_bytes(caps[..4].try_into().unwrap());
        const NONLOCAL: u32 = 0x20000000;
        const LOCAL: u32 = 0x10000000;
        const TYPES: u32 = 0x000000fc | 0x200 | 0x1000 | 0x2000 | 0x4000 | 0x20000 | 0x400000;
        if flags & !(LOCAL | NONLOCAL | TYPES) != 0
            || flags & (LOCAL | NONLOCAL) == (LOCAL | NONLOCAL)
            || extended && caps[4..size].iter().any(|&b| b != 0)
        {
            return Err(Error::InvalidCaps);
        }
        let (mut capacity, mut available) = self.available_video_memory();
        if flags & NONLOCAL != 0 {
            capacity = 0;
            available = 0;
        } else if total.is_some() {
            self.inner.adapter.primaries.borrow_mut().retain(|weak| {
                let Some(inner) = weak.upgrade() else {
                    return false;
                };
                if let Ok(image) =
                    super::Surface::from_record(inner, self.surface_version()).backing_image()
                {
                    capacity = capacity
                        .saturating_sub(u64::from(image.pitch()) * u64::from(image.height()));
                }
                true
            });
        }
        if let Some(out) = total {
            *out = capacity.min(u32::MAX.into()) as u32;
        }
        if let Some(out) = free {
            *out = available.min(u32::MAX.into()) as u32;
        }
        Ok(())
    }
    pub fn write_device_identifier(&self, flags: u32, dest: &mut [u8]) -> Result<(), Error> {
        let size = match self.version {
            Version::V4 => 1064,
            Version::V7 => 1072,
            _ => return Err(Error::Unsupported),
        };
        if flags & !1 != 0 || dest.len() < size {
            return Err(Error::InvalidParams);
        }
        let out = &mut dest[..size];
        out.fill(0);
        let driver = b"ringdx";
        let description = self.inner.adapter.description.as_bytes();
        out[..driver.len()].copy_from_slice(driver);
        out[512..512 + description.len()].copy_from_slice(description);
        // Unknown PCI identifiers and uncertified WHQL version are zero.
        out[1024..1032].copy_from_slice(&0x1_0000_0000_0000u64.to_le_bytes());
        out[1048..1064].copy_from_slice(&self.inner.adapter.guid);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::directdraw::{CooperativeLevel, SurfaceDesc};
    use crate::graphics::PixelFormat::Xrgb8888;

    #[test]
    fn enumerate_create_and_identifier_use_same_inventory_and_guest_layout() {
        let base = DisplayMode::new(640, 480, 32, 60);
        let mut session = DisplaySession::with_modes(base, vec![base], 32).unwrap();
        let secondary = [3; 16];
        session
            .add_attached_display(secondary, 9, base, vec![base], 16)
            .unwrap();
        let mut plain = Vec::new();
        session
            .enumerate_a(Enumeration::Legacy, |a| {
                plain.push(a);
                true
            })
            .unwrap();
        assert_eq!(plain.len(), 1);
        assert_eq!(plain[0].guid, None);
        assert_eq!(&plain[0].name, b"\\\\.\\DISPLAY1\0");
        let mut extended = Vec::new();
        session
            .enumerate_w(Enumeration::Extended(1), |a| {
                extended.push(a);
                true
            })
            .unwrap();
        assert_eq!(extended.len(), 2);
        assert_eq!(extended[0].monitor, None);
        assert_eq!(extended[1].monitor, Some(9));
        assert_eq!(extended[1].name.last(), Some(&0));
        let a = AdapterSelector::decode(42, |p| {
            assert_eq!(p, 42);
            Ok(extended[1].guid.unwrap())
        })
        .unwrap();
        for (ptr, selector) in [
            (0, AdapterSelector::Default),
            (1, AdapterSelector::HardwareOnly),
            (2, AdapterSelector::EmulationOnly),
        ] {
            assert_eq!(
                AdapterSelector::decode(ptr, |_| panic!("selector is not a pointer")).unwrap(),
                selector
            );
        }
        let dd = session.create_ex(a, IID_DIRECTDRAW7, 0).unwrap();
        let mut bytes = [0xa5; 1080];
        dd.write_device_identifier(1, &mut bytes).unwrap();
        assert_eq!(&bytes[1048..1064], &secondary);
        assert_eq!(&bytes[1064..1072], &[0; 8]);
        assert_eq!(&bytes[1072..], &[0xa5; 8]);
        let legacy = session.create(a, 0).unwrap().query_interface(Version::V4);
        assert!(!legacy.supports_d3d7());
        assert!(dd.supports_d3d7());
        let mut old = [0xa5; 1065];
        legacy.write_device_identifier(0, &mut old).unwrap();
        assert_eq!(&old[..1064], &bytes[..1064]);
        assert_eq!(old[1064], 0xa5);
        assert!(matches!(
            session.create_ex(a, [0; 16], 0),
            Err(Error::InvalidParams)
        ));
        assert!(matches!(session.create(a, 17), Err(Error::NoAggregation)));
        assert!(matches!(
            session.create(AdapterSelector::Guid([4; 16]), 0),
            Err(Error::InvalidAdapter)
        ));
        assert_eq!(
            session.enumerate_w(Enumeration::Extended(8), |_| panic!()),
            Err(Error::InvalidParams)
        );
        let mut calls = 0;
        session
            .enumerate_a(Enumeration::Extended(7), |_| {
                calls += 1;
                false
            })
            .unwrap();
        assert_eq!(calls, 1);
    }

    #[test]
    fn exclusive_transitions_serialize_shared_mode_and_guest_allocations() {
        let base = DisplayMode::new(640, 480, 32, 60);
        let next = DisplayMode::new(800, 600, 16, 75);
        let session = DisplaySession::with_modes(base, vec![base, next], 32).unwrap();
        let a = session
            .create_ex(AdapterSelector::Default, IID_DIRECTDRAW7, 0)
            .unwrap();
        let b = session.create(AdapterSelector::Default, 0).unwrap();
        b.set_cooperative_flags(None, 8).unwrap();
        let video = b
            .create_surface(SurfaceDesc::offscreen(2, 2, Xrgb8888))
            .unwrap();
        let mut managed_desc = SurfaceDesc::texture(2, 2, Xrgb8888);
        managed_desc.managed = true;
        let managed = b.create_surface(managed_desc).unwrap();
        let img = managed.texture_image().unwrap();
        img.try_write(|v| v[0] = 46).unwrap();
        assert_eq!(a.available_video_memory(), (32, 16));
        let resident = img.reserve_video_memory().unwrap().unwrap();
        let submitted = img.reserve_video_memory().unwrap().unwrap();
        assert_eq!(a.available_video_memory(), (32, 0));
        a.set_cooperative_flags(Some(10), 17).unwrap();
        assert_eq!(b.test_cooperative_level(), Err(Error::ExclusiveAlreadySet));
        assert_eq!(
            b.set_cooperative_flags(Some(20), 17),
            Err(Error::ExclusiveAlreadySet)
        );
        assert_eq!(
            b.cooperative_level(),
            Some(CooperativeLevel::Normal { window: None })
        );
        let pending = video
            .backing_image()
            .unwrap()
            .reserve_video_memory()
            .unwrap()
            .unwrap();
        a.set_display_mode(800, 600, 16, 75).unwrap();
        assert_eq!(b.display_mode(), next);
        assert!(video.is_lost());
        assert!(!managed.is_lost());
        assert_eq!(img.try_read(|bytes| bytes[0]).unwrap(), 46);
        drop(resident);
        assert_eq!(a.available_video_memory(), (32, 0));
        drop(submitted);
        assert_eq!(a.available_video_memory(), (32, 16));
        drop(pending);
        assert_eq!(a.available_video_memory(), (32, 32));
        drop(a);
        assert_eq!(b.display_mode(), base);
        b.test_cooperative_level().unwrap();
        b.set_cooperative_flags(Some(20), 17).unwrap();
        video.restore().unwrap();
        assert_eq!(b.available_video_memory(), (32, 16));
    }

    #[test]
    fn native_budget_outputs_and_group_restoration_follow_retained_back_buffers() {
        let base = DisplayMode::new(640, 480, 32, 60);
        let next = DisplayMode::new(800, 600, 16, 60);
        let dd = DirectDraw::with_modes(Version::V7, base, vec![base, next], 32).unwrap();
        dd.set_cooperative_flags(Some(14), 17).unwrap();
        let front = dd
            .create_surface(SurfaceDesc::flip_chain(2, 2, Xrgb8888, 1))
            .unwrap();
        let back = front.back_buffer(0).unwrap();
        let mut caps = [0; 16];
        caps[..4].copy_from_slice(&0x1000u32.to_le_bytes());
        let (mut total, mut free) = (0, 99);
        dd.get_available_vid_mem(&caps, Some(&mut total), Some(&mut free))
            .unwrap();
        assert_eq!((total, free), (16, 0));
        assert_eq!(
            dd.get_available_vid_mem(&caps[..4], None, Some(&mut free)),
            Err(Error::InvalidParams)
        );
        let dd2 = dd.query_interface(Version::V2);
        dd2.get_available_vid_mem(&caps[..4], None, Some(&mut free))
            .unwrap();
        caps[4] = 1;
        assert_eq!(
            dd.get_available_vid_mem(&caps, Some(&mut total), None),
            Err(Error::InvalidCaps)
        );
        assert_eq!(total, 16);
        let submitted = back
            .render_image()
            .unwrap()
            .reserve_video_memory()
            .unwrap()
            .unwrap();
        assert_eq!(
            dd.set_display_mode(800, 600, 16, 60),
            Err(Error::OutOfVideoMemory)
        );
        assert!(!front.is_lost() && !back.is_lost());
        // A host activation loss can release the active chain even when a
        // larger mode could not have replaced it atomically.
        dd.set_active(false);
        dd.set_active(true);
        dd.set_display_mode(800, 600, 16, 60).unwrap();
        assert_eq!(back.restore(), Err(Error::ImplicitlyCreated));
        assert_eq!(front.restore(), Err(Error::WrongMode));
        dd.restore_display_mode().unwrap();
        assert_eq!(front.restore(), Err(Error::OutOfVideoMemory));
        assert!(front.is_lost() && back.is_lost());
        assert_eq!(dd.available_video_memory(), (32, 16));
        drop(submitted);
        front.restore().unwrap();
        assert!(!front.is_lost() && !back.is_lost());
        assert_eq!(dd.available_video_memory(), (32, 0));
    }
}
