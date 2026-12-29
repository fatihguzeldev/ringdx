use super::{Error, Host, Interface, Object, Process, Result, Value, Write, memory, monitor};
use crate::dxgi::{
    self, FullscreenState, ModeChange, Monitor, MonitorTarget, Output, SwapChain, SwapChainTarget,
};
use std::rc::Rc;

const MODE_CHANGE_IN_PROGRESS: u64 = 0x087a0008;

impl Process {
    pub(super) fn set_fullscreen(
        &self,
        host: &mut impl Host,
        chain: &mut SwapChain,
        fullscreen: bool,
        address: u64,
    ) -> Result<u64> {
        match chain.target() {
            SwapChainTarget::Composition => return Err(Error::INVALID_CALL),
            SwapChainTarget::CoreWindow(_) if fullscreen => {
                return Err(dxgi::Error::NOT_CURRENTLY_AVAILABLE.into());
            }
            _ => (),
        }
        if !fullscreen {
            if address != 0 {
                return Err(Error::INVALID_CALL);
            }
            if let Some(state) = chain.fullscreen.as_mut()
                && state.lease.is_active()
                && state.lease.leave()? == ModeChange::InProgress
            {
                return Ok(MODE_CHANGE_IN_PROGRESS);
            }
            if chain.fullscreen.take().is_some() {
                chain.fullscreen_mode_changed();
            }
            return Ok(0);
        }

        let explicit = if address == 0 {
            None
        } else {
            let Object::Monitor(monitor) = self.get(host, address, Interface::DxgiOutput)? else {
                return Err(Error::INVALID_CALL);
            };
            if !monitor.adapter.same_session(chain.device().adapter()) {
                return Err(Error::INVALID_CALL);
            }
            Some(monitor)
        };
        enter_fullscreen(host, chain, explicit, false, self.process_id)
    }

    pub(super) fn get_fullscreen(
        &mut self,
        host: &mut impl Host,
        chain: &SwapChain,
        fullscreen: u64,
        output: u64,
    ) -> Result<u64> {
        let state = chain.active_fullscreen();
        let value = u32::from(state.is_some()).to_le_bytes();
        let mut writes = Vec::with_capacity(2);
        if fullscreen != 0 {
            memory::validate_output(host, fullscreen, 4)?;
            writes.push(Write {
                address: fullscreen,
                value: Value::Bytes(&value),
            });
        }
        if output != 0 {
            memory::validate_output(host, output, memory::pointer_bytes(host))?;
            let reference = state
                .map(|state| {
                    self.export(
                        Object::Monitor(state.monitor.clone()),
                        Interface::DxgiOutput,
                    )
                })
                .transpose()?;
            writes.push(Write {
                address: output,
                value: Value::Interface(reference),
            });
        }
        self.publish(host, &writes)?;
        Ok(0)
    }
}

pub(super) fn enter_fullscreen(
    host: &mut impl Host,
    chain: &mut SwapChain,
    explicit: Option<Rc<Monitor>>,
    initial: bool,
    process_id: u64,
) -> Result<u64> {
    chain.device().check_live()?;
    // A present queue exists only on D3D12 direct-queue flip chains. Both
    // creation and SetFullscreenState must enforce the same HWND restriction.
    if chain.details().flags & dxgi::FRAME_LATENCY_WAITABLE_OBJECT != 0
        && (chain.target() != SwapChainTarget::Hwnd || chain.present_queue().is_none())
    {
        return Err(dxgi::Error::INVALID_CALL.into());
    }
    let Output::Window { handle, .. } = chain.desc().output else {
        return Err(dxgi::Error::NOT_CURRENTLY_AVAILABLE.into());
    };
    let active = chain.active_fullscreen();
    if active.is_some_and(|state| {
        explicit
            .as_ref()
            .is_none_or(|monitor| state.monitor.same_output(monitor))
    }) {
        return Ok(0);
    }
    if explicit
        .as_ref()
        .is_some_and(|monitor| !monitor.is_connected())
    {
        return Err(dxgi::Error::NOT_CURRENTLY_AVAILABLE.into());
    }

    let target = explicit
        .as_ref()
        .map_or(MonitorTarget::Window(handle), |monitor| monitor.target());
    let desc = match monitor::lookup(host, target) {
        Ok(desc) if desc.attached_to_desktop => desc,
        Ok(_) | Err(Error::UNSUPPORTED) => return Err(dxgi::Error::NOT_CURRENTLY_AVAILABLE.into()),
        Err(error) if error == dxgi::Error::NOT_FOUND.into() => {
            return Err(dxgi::Error::NOT_CURRENTLY_AVAILABLE.into());
        }
        Err(error) => return Err(error),
    };
    let monitor = match explicit {
        Some(monitor) => monitor,
        None => chain
            .device()
            .adapter()
            .parent()
            .live_output(desc.adapter_luid, desc.handle)
            .map_err(|_| dxgi::Error::NOT_CURRENTLY_AVAILABLE)?,
    };
    if chain
        .fullscreen
        .as_ref()
        .is_some_and(|state| !state.lease.is_active() || !state.claim.is_live())
    {
        chain.fullscreen = None;
    }
    let claim = monitor.claim_fullscreen(chain.device(), process_id)?;
    if let Some(state) = chain.fullscreen.as_mut()
        && state.lease.is_active()
    {
        return match state.lease.change_output(&desc)? {
            ModeChange::Complete(()) if claim.is_live() => {
                state.monitor = monitor;
                state.claim = claim;
                state.rotation = desc.rotation;
                state.invalidate_statistics();
                chain.fullscreen_mode_changed();
                Ok(0)
            }
            ModeChange::Complete(()) => {
                chain.fullscreen = None;
                Err(dxgi::Error::NOT_CURRENTLY_AVAILABLE.into())
            }
            ModeChange::InProgress => Ok(MODE_CHANGE_IN_PROGRESS),
        };
    }
    chain.fullscreen = None;
    match host.acquire_dxgi_fullscreen_with_mode_switch(
        handle,
        &desc,
        chain.details().flags & 2 != 0,
    )? {
        ModeChange::Complete(lease) if lease.is_active() && claim.is_live() => {
            chain.fullscreen = Some(FullscreenState::new(monitor, lease, claim, desc.rotation));
            if !initial {
                chain.fullscreen_mode_changed();
            }
            Ok(0)
        }
        ModeChange::Complete(_) => Err(dxgi::Error::NOT_CURRENTLY_AVAILABLE.into()),
        ModeChange::InProgress => Ok(MODE_CHANGE_IN_PROGRESS),
    }
}

pub(super) fn resize_target(chain: &mut SwapChain, mode: dxgi::DisplayMode) -> Result<Option<u64>> {
    let Some(state) = chain
        .fullscreen
        .as_mut()
        .filter(|state| state.lease.is_active() && state.claim.is_live())
    else {
        return Ok(None);
    };
    Ok(Some(match state.lease.resize_target(mode)? {
        ModeChange::Complete(extent) if state.claim.is_live() && state.lease.is_active() => {
            state.invalidate_statistics();
            chain.set_window_extent(extent)?;
            0
        }
        ModeChange::Complete(_) => return Err(dxgi::Error::NOT_CURRENTLY_AVAILABLE.into()),
        ModeChange::InProgress => MODE_CHANGE_IN_PROGRESS,
    }))
}

pub(super) fn frame_statistics(
    host: &mut impl Host,
    chain: &SwapChain,
    address: u64,
) -> Result<u64> {
    if address == 0 {
        return Err(Error::INVALID_CALL);
    }
    memory::validate_output(host, address, 32)?;
    chain.device().check_live()?;
    // Windowed bitblt chains return all-zero statistics.
    let stats = if let Some(state) = chain.active_fullscreen() {
        let observed = state.frame_statistics();
        chain.device().check_live()?;
        observed?
    } else if chain.desc().effect.is_flip() {
        let timing = chain.latest_flip_timing()?;
        dxgi::FrameStatistics {
            present_count: timing.presents,
            present_refresh_count: timing.refresh,
            sync_refresh_count: timing.refresh,
            sync_qpc_time: host.dxgi_presentation_qpc(timing.clock_ns),
            sync_gpu_time: 0,
        }
    } else {
        dxgi::FrameStatistics::default()
    };
    write_statistics(host, address, stats)
}

pub(super) fn write_statistics(
    host: &mut impl Host,
    address: u64,
    stats: dxgi::FrameStatistics,
) -> Result<u64> {
    let mut bytes = [0; 32];
    bytes[0..4].copy_from_slice(&stats.present_count.to_le_bytes());
    bytes[4..8].copy_from_slice(&stats.present_refresh_count.to_le_bytes());
    bytes[8..12].copy_from_slice(&stats.sync_refresh_count.to_le_bytes());
    bytes[16..24].copy_from_slice(&stats.sync_qpc_time.to_le_bytes());
    bytes[24..32].copy_from_slice(&stats.sync_gpu_time.to_le_bytes());
    memory::bytes(host, address, &bytes)
}
