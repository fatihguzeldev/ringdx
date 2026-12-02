use super::{Error, Host, Interface, Object, Process, Result, memory};
use crate::dxgi::{Factory, Monitor, MonitorDesc, MonitorTarget};

fn lookup(host: &impl Host, target: MonitorTarget) -> Result<MonitorDesc> {
    let desc = host.dxgi_monitor(target)?;
    let matches = match target {
        MonitorTarget::AdapterIndex { adapter_luid, .. } => desc.adapter_luid == adapter_luid,
        MonitorTarget::Handle {
            adapter_luid,
            handle,
        } => desc.adapter_luid == adapter_luid && desc.handle == handle,
        MonitorTarget::Window(_) => true,
    };
    if !matches
        || desc.handle == 0
        || host.pointer_width() == crate::graphics::PointerWidth::Bits32
            && desc.handle > u32::MAX as u64
    {
        return Err(Error::INVALID_CALL);
    }
    Ok(desc)
}

impl Process {
    pub(super) fn monitor_output(
        &mut self,
        host: &mut impl Host,
        factory: &Factory,
        target: MonitorTarget,
        address: u64,
    ) -> Result<u64> {
        if address == 0 {
            return Err(Error::INVALID_CALL);
        }
        memory::validate_output(host, address, memory::pointer_bytes(host))?;
        let desc = lookup(host, target)?;
        let adapter = factory.adapter_with_luid(desc.adapter_luid)?;
        self.output(
            host,
            address,
            Object::Monitor(adapter.monitor(desc.handle)),
            Interface::DxgiOutput,
        )?;
        Ok(0)
    }
}

pub(super) fn description(host: &mut impl Host, monitor: &Monitor, address: u64) -> Result<u64> {
    if address == 0 {
        return Err(Error::INVALID_CALL);
    }
    let desc = lookup(
        host,
        MonitorTarget::Handle {
            adapter_luid: monitor.adapter.desc().luid,
            handle: monitor.handle,
        },
    )?;
    let mut bytes = [0; 96];
    for (target, code_unit) in bytes[..64].chunks_exact_mut(2).zip(desc.device_name) {
        target.copy_from_slice(&code_unit.to_le_bytes());
    }
    for (target, coordinate) in bytes[64..80].chunks_exact_mut(4).zip(desc.desktop_rect) {
        target.copy_from_slice(&coordinate.to_le_bytes());
    }
    bytes[80..84].copy_from_slice(&u32::from(desc.attached_to_desktop).to_le_bytes());
    bytes[84..88].copy_from_slice(&desc.rotation.to_le_bytes());
    let pointer = memory::pointer_bytes(host);
    let size = 88 + pointer;
    bytes[88..size].copy_from_slice(&desc.handle.to_le_bytes()[..pointer]);
    memory::bytes(host, address, &bytes[..size])
}
