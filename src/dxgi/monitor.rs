use super::Adapter;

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
}

impl Monitor {
    pub fn target(&self) -> MonitorTarget {
        MonitorTarget::Handle {
            adapter_luid: self.adapter.desc().luid,
            handle: self.handle,
        }
    }
}
