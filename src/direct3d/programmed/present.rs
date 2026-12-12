use super::{device::Chain, resources::Handle, *};
use crate::graphics::{BlitCompletion, Image, RenderError, Renderer, SignedRect};
use std::{
    cell::RefCell,
    rc::{Rc, Weak},
};

#[derive(Clone, Debug, Default)]
pub struct PresentRequest {
    pub source: Option<SignedRect>,
    pub destination: Option<SignedRect>,
    pub window_override: Option<u64>,
    pub dirty_region: Option<Vec<SignedRect>>,
    pub flags: u32,
}
impl PresentRequest {
    fn window(&self, params: PresentationParameters, focus: u64) -> u64 {
        self.window_override
            .filter(|w| *w != 0)
            .unwrap_or(if params.window != 0 {
                params.window
            } else {
                focus
            })
    }
    pub fn full() -> Self {
        Self::default()
    }
}
pub struct Presented {
    pub image: Image,
    pub count: u64,
    pub status: PresentStatus,
}
enum Submission {
    Sent(Option<BlitCompletion>),
    Wait(BlitCompletion),
}
pub enum PresentAttempt {
    Accepted(Presented),
    Wait(PresentWait),
}
/// A reason to retry. Hiding the output never retires an in-flight GPU backing.
#[derive(Clone, Debug)]
pub struct PresentWait {
    blocked: BlitCompletion,
    hidden: Option<BlitCompletion>,
}
impl PresentWait {
    pub fn is_complete(&self) -> bool {
        self.blocked.is_complete()
            || self
                .hidden
                .as_ref()
                .is_some_and(BlitCompletion::is_complete)
    }
    pub async fn wait(&self) {
        if let Some(hidden) = &self.hidden {
            self.blocked.wait_or(hidden).await;
        } else {
            self.blocked.wait().await;
        }
    }
}
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct DisplayStats {
    pub present_count: u64,
    pub present_refresh: u32,
    pub sync_refresh: u32,
    pub sync_qpc: u64,
    pub sync_gpu: u64,
}
#[derive(Default)]
pub(super) struct PresentHistory {
    pub(super) accepted: u64,
    discarded_through: u64,
    displayed: Option<DisplayStats>,
    started: std::cell::Cell<bool>,
}
impl PresentHistory {
    pub(super) fn discontinue(&mut self, accepted: u64) {
        self.accepted = accepted;
        self.discarded_through = accepted;
        self.displayed = None;
        self.started.set(false);
    }
    fn report(&mut self, stats: DisplayStats) -> Result<()> {
        if stats.present_count <= self.discarded_through
            || stats.present_count > self.accepted
            || self.displayed.is_some_and(|s| {
                stats.present_count <= s.present_count || stats.sync_qpc < s.sync_qpc
            })
        {
            return Err(Error::INVALID_CALL);
        }
        self.displayed = Some(stats);
        Ok(())
    }
    fn statistics(&self, p: PresentationParameters) -> Result<DisplayStats> {
        if p.windowed && p.swap_effect != SwapEffect::FlipEx {
            return Ok(DisplayStats::default());
        }
        if !self.started.replace(true) {
            return Err(Error::PRESENT_STATISTICS_DISJOINT);
        }
        self.displayed.ok_or(Error::NOT_AVAILABLE)
    }
}
pub(super) struct Additional {
    handle: Handle,
    params: PresentationParameters,
    chain: RefCell<Chain>,
}
#[derive(Clone)]
pub struct SwapChain(Rc<Additional>, Handle);
impl SwapChain {
    fn exposed(core: Rc<Additional>) -> Self {
        let handle = core.handle.reference(true);
        Self(core, handle)
    }
    pub(super) fn reference(&self, external: bool) -> Self {
        Self(self.0.clone(), self.1.reference(external))
    }
    pub(super) fn id(&self) -> u64 {
        self.0.handle.life.id
    }
    pub(super) fn life(&self) -> &super::resources::Life {
        &self.1.life
    }
    pub fn back_buffer(&self, index: u32) -> Result<Surface> {
        let mut surface = self.0.chain.borrow().back(index as usize)?.reference(true);
        surface.parent = Some(Rc::new(resources::SurfaceParent::Additional(
            self.reference(false),
        )));
        Ok(surface)
    }
    pub fn last_present_count(&self) -> u64 {
        self.0.chain.borrow().history.accepted
    }
    pub fn parameters(&self) -> PresentationParameters {
        self.0.params
    }
}
const DONOTWAIT: u32 = 1;
const LINEAR: u32 = 2;
const DONOTFLIP: u32 = 4;
const FORCEIMMEDIATE: u32 = 0x100;
fn output_frame(
    render: &mut impl Renderer,
    image: &Image,
    req: &PresentRequest,
    gamma: Option<&Rc<crate::directdraw::GammaRamp>>,
    copies: bool,
) -> std::result::Result<Option<BlitCompletion>, RenderError> {
    if copies {
        render.present_copy_image(
            image,
            req.source,
            req.destination,
            req.dirty_region.as_deref(),
            gamma,
        )?
    } else if let Some(gamma) = gamma {
        render.present_gamma_image(image, gamma)?
    } else {
        render.present_image(image)?
    }
    render.blit_completion()
}
impl Device {
    pub fn create_additional_swap_chain(
        &mut self,
        params: PresentationParameters,
    ) -> Result<SwapChain> {
        self.live()?;
        if !params.windowed {
            return Err(Error::INVALID_CALL);
        }
        let params = params.checked(&self.factory)?;
        self.factory.limits().check_extent(
            TextureKind::Texture2D,
            params.width,
            params.height,
            1,
        )?;
        let chain = Chain::new(self.owner, self.generation, params)?;
        let handle = self.new_handle(Pool::Default)?;
        // Exported subresources also keep their own reset blockers if the chain object is released.
        for s in chain.buffers.iter() {
            self.resources.push(Rc::downgrade(&s.handle.life))
        }
        self.extra_chains.retain(|x| x.strong_count() != 0);
        let extra = Rc::new(Additional {
            handle,
            params,
            chain: RefCell::new(chain),
        });
        self.extra_chains.push(Rc::downgrade(&extra));
        Ok(SwapChain::exposed(extra))
    }
    pub fn swap_chain_count(&self) -> usize {
        1 + self
            .extra_chains
            .iter()
            .filter(|x| x.strong_count() != 0)
            .count()
    }
    pub fn additional_swap_chain(&self, index: usize) -> Result<SwapChain> {
        self.extra_chains
            .iter()
            .filter_map(Weak::upgrade)
            .nth(index)
            .map(SwapChain::exposed)
            .ok_or(Error::INVALID_CALL)
    }
    /// The active adapter mode can differ from the chain's requested buffer size.
    pub fn swap_chain_display_mode(&self, chain: usize) -> Result<super::abi::DisplayModeEx> {
        if chain != 0 {
            let extra = self.additional_swap_chain(chain - 1)?;
            self.validate(extra.life())?;
        }
        self.factory.display_mode(self.creation.adapter)
    }
    fn display_clock(&self, chain: usize) -> Result<crate::directdraw::DisplayMode> {
        let mode = self.swap_chain_display_mode(chain)?;
        Ok(crate::directdraw::DisplayMode::new(
            mode.width,
            mode.height,
            32,
            mode.refresh_hz.max(1),
        ))
    }
    pub fn raster_status(
        &self,
        chain: usize,
        elapsed_ns: u64,
    ) -> Result<crate::directdraw::ScanPosition> {
        Ok(self.display_clock(chain)?.scan_position(elapsed_ns))
    }
    /// Delay in nanoseconds on the same virtual clock used by GetRasterStatus.
    pub fn wait_for_vblank(&self, chain: usize, elapsed_ns: u64) -> Result<u64> {
        if self.version != Version::D3d9Ex {
            return Err(Error::INVALID_CALL);
        }
        self.live()?;
        Ok(self.display_clock(chain)?.blank_wait(elapsed_ns, true))
    }
    /// Park the calling guest through its host timer. Dropping the call drops the timer future.
    pub async fn wait_for_vblank_with<F: std::future::Future<Output = Result<()>>>(
        &self,
        chain: usize,
        elapsed_ns: u64,
        sleep: impl FnOnce(std::time::Duration) -> F,
    ) -> Result<()> {
        let delay = self.wait_for_vblank(chain, elapsed_ns)?;
        sleep(std::time::Duration::from_nanos(delay)).await?;
        self.live()
    }

    pub fn set_gamma_ramp(
        &mut self,
        chain: usize,
        flags: u32,
        ramp: &crate::directdraw::GammaRamp,
    ) -> Result<()> {
        if flags > 1 {
            return Err(Error::INVALID_CALL);
        }
        let extra = if chain == 0 {
            None
        } else {
            Some(self.additional_swap_chain(chain - 1)?)
        };
        let p = extra.as_ref().map_or(self.params, SwapChain::parameters);
        if self.version == Version::D3d8 && p.windowed {
            return Ok(());
        }
        let next = if ramp.iter().all(|channel| {
            channel
                .iter()
                .enumerate()
                .all(|(i, v)| *v == i as u16 * 257)
        }) {
            None
        } else {
            Some(Rc::new(*ramp))
        };
        if let Some(s) = extra {
            s.0.chain.borrow_mut().gamma = next
        } else {
            self.chain.gamma = next
        };
        Ok(())
    }
    pub fn gamma_ramp(&self, chain: usize) -> Result<Rc<crate::directdraw::GammaRamp>> {
        let value = if chain == 0 {
            self.chain.gamma.clone()
        } else {
            self.additional_swap_chain(chain - 1)?
                .0
                .chain
                .borrow()
                .gamma
                .clone()
        };
        Ok(value.unwrap_or_else(|| Rc::new([std::array::from_fn(|n| n as u16 * 257); 3])))
    }
    fn primary_window(&self) -> u64 {
        if self.params.window != 0 {
            self.params.window
        } else {
            self.creation.focus_window
        }
    }
    /// For a null HWND the host checks fullscreen ownership. With a window it
    /// reports client-area occlusion, which can include other logical windows.
    pub fn check_device_state_on(
        &self,
        renderer: &impl Renderer,
        window: u64,
        host_occluded: bool,
    ) -> Result<PresentStatus> {
        let hidden = window != 0
            && renderer
                .output_hidden(window, self.primary_window())
                .is_some_and(|signal| signal.is_complete());
        self.checked_present_status(
            host_occluded || hidden || window == 0 && self.output.occluded(),
        )
    }

    pub fn present(
        &mut self,
        render: &mut impl Renderer,
        request: PresentRequest,
    ) -> Result<Presented> {
        match self.attempt_output(render, None, &request)? {
            PresentAttempt::Accepted(p) => Ok(p),
            PresentAttempt::Wait(_) => Err(Error::WAS_STILL_DRAWING),
        }
    }
    /// Attempt an implicit or additional swap chain on its configured or overridden window.
    pub fn attempt_output(
        &mut self,
        render: &mut impl Renderer,
        extra: Option<&SwapChain>,
        request: &PresentRequest,
    ) -> Result<PresentAttempt> {
        self.prepare_9on12(render)?;
        let (params, gamma, pending_tick) = if let Some(swap) = extra {
            self.validate(&swap.0.handle.life)?;
            let chain = swap.0.chain.borrow();
            (
                swap.0.params,
                chain.gamma.clone(),
                chain.next_refresh.clone(),
            )
        } else {
            (
                self.params,
                self.chain.gamma.clone(),
                self.chain.next_refresh.clone(),
            )
        };
        let periods = params.refresh_periods(self.version);
        let copies = params.swap_effect.copies();
        let primary_window = self.primary_window();
        let pending_tick = pending_tick.filter(|tick| !tick.is_complete());
        let hidden = if self.version == Version::D3d9Ex {
            render.output_hidden(
                request.window(params, self.creation.focus_window),
                primary_window,
            )
        } else {
            None
        };
        let mut next_tick = None;
        let frame = self.attempt_with(extra, request, hidden, |image, req, window| {
            render
                .with_present_window(window, primary_window, |render| {
                    if periods > 0
                        && req.flags & FORCEIMMEDIATE == 0
                        && let Some(tick) = &pending_tick
                    {
                        return Ok(Submission::Wait(tick.clone()));
                    }
                    if periods > 0 {
                        next_tick = match pending_tick {
                            Some(ref tick) => Some(tick.clone()),
                            None => render.next_display_refresh(periods)?,
                        };
                    }
                    output_frame(render, image, req, gamma.as_ref(), copies).map(Submission::Sent)
                })
                .map_err(Error::from)
        })?;
        if let PresentAttempt::Accepted(ref p) = frame
            && p.status == PresentStatus::Presented
        {
            if let Some(swap) = extra {
                swap.0.chain.borrow_mut().next_refresh = next_tick;
            } else {
                self.chain.next_refresh = next_tick;
            }
        }
        Ok(frame)
    }
    /// The host can suspend the guest's native call while the named backing or canvas is busy.
    pub async fn present_when_ready(
        &mut self,
        render: &mut impl Renderer,
        request: PresentRequest,
    ) -> Result<Presented> {
        self.present_chain_when_ready(render, None, request).await
    }
    pub async fn present_chain_when_ready(
        &mut self,
        render: &mut impl Renderer,
        extra: Option<&SwapChain>,
        request: PresentRequest,
    ) -> Result<Presented> {
        loop {
            match self.attempt_output(render, extra, &request)? {
                PresentAttempt::Accepted(frame) => return Ok(frame),
                PresentAttempt::Wait(fence) => fence.wait().await,
            }
        }
    }
    pub async fn present_with_wait(
        &mut self,
        extra: Option<&SwapChain>,
        request: PresentRequest,
        mut submit: impl FnMut(&Image, &PresentRequest, u64) -> Result<Option<BlitCompletion>>,
    ) -> Result<Presented> {
        loop {
            match self.attempt_with(extra, &request, None, |image, req, window| {
                submit(image, req, window).map(Submission::Sent)
            })? {
                PresentAttempt::Accepted(frame) => return Ok(frame),
                PresentAttempt::Wait(fence) => fence.wait().await,
            }
        }
    }
    pub fn present_with(
        &mut self,
        request: PresentRequest,
        submit: impl FnOnce(&Image, &PresentRequest, u64) -> Result<Option<BlitCompletion>>,
    ) -> Result<Presented> {
        match self.attempt_present(None, request, submit)? {
            PresentAttempt::Accepted(p) => Ok(p),
            PresentAttempt::Wait(_) => Err(Error::WAS_STILL_DRAWING),
        }
    }
    pub fn attempt_present(
        &mut self,
        extra: Option<&SwapChain>,
        request: PresentRequest,
        submit: impl FnOnce(&Image, &PresentRequest, u64) -> Result<Option<BlitCompletion>>,
    ) -> Result<PresentAttempt> {
        self.attempt_with(extra, &request, None, |image, req, window| {
            submit(image, req, window).map(Submission::Sent)
        })
    }
    fn attempt_with(
        &mut self,
        extra: Option<&SwapChain>,
        request: &PresentRequest,
        hidden: Option<BlitCompletion>,
        submit: impl FnOnce(&Image, &PresentRequest, u64) -> Result<Submission>,
    ) -> Result<PresentAttempt> {
        if self.classic_loss() {
            self.loss_reported = true;
            return Err(Error::DEVICE_LOST);
        }
        self.live()?;
        if let Some(e) = extra {
            self.validate(&e.0.handle.life)?
        }
        let p = extra.map_or(self.params, SwapChain::parameters);
        let mut external = extra.map(|e| e.0.chain.borrow_mut());
        let chain = external.as_deref_mut().unwrap_or(&mut self.chain);
        let flip_ex = p.swap_effect == SwapEffect::FlipEx;
        let copy = p.swap_effect.copies();
        let touches_rects = request.source.is_some()
            || request.destination.is_some()
            || request.dirty_region.is_some();
        if self.scene
            && self.targets[0]
                .as_ref()
                .is_some_and(|target| chain.back(0).is_ok_and(|back| back.id() == target.id()))
            || request.flags & !(DONOTWAIT | LINEAR | DONOTFLIP | FORCEIMMEDIATE) != 0
            || self.version != Version::D3d9Ex
                && (extra.is_none() && request.flags != 0
                    || request.flags & !(DONOTWAIT | LINEAR) != 0)
            || !copy && touches_rects
            || flip_ex && request.window_override.is_some_and(|window| window != 0)
            || request.flags & FORCEIMMEDIATE != 0 && !flip_ex
            || request.flags & DONOTFLIP != 0 && p.windowed && !flip_ex
        {
            return Err(Error::INVALID_CALL);
        }
        if request.source.is_some_and(|r| !r.valid())
            || request.destination.is_some_and(|r| !r.valid())
            || request
                .dirty_region
                .as_ref()
                .is_some_and(|rects| rects.iter().any(|r| !r.valid()))
        {
            return Err(Error::INVALID_CALL);
        }
        if request.flags & LINEAR != 0 {
            return Err(Error::NOT_AVAILABLE);
        }
        let back = chain.back(0)?;
        back.life().check_interop()?;
        if back.image.leased() {
            return Err(Error::INVALID_CALL);
        }
        let image = if request.flags & DONOTFLIP != 0 && chain.buffers.len() > chain.visible {
            let previous =
                &chain.buffers[(chain.cursor + chain.buffers.len() - 1) % chain.buffers.len()];
            previous.life().check_interop()?;
            previous.image.clone()
        } else {
            back.image.clone()
        };
        let occluded = self.occluded
            || self.output.occluded()
            || hidden.as_ref().is_some_and(BlitCompletion::is_complete);
        if self.version == Version::D3d9Ex
            && (occluded || self.mode_changed || self.output.mode_changed())
        {
            return Ok(PresentAttempt::Accepted(Presented {
                image,
                count: chain.history.accepted,
                status: if occluded {
                    PresentStatus::Occluded
                } else {
                    PresentStatus::ModeChanged
                },
            }));
        }
        self.submitted_presents.retain(|(_, f, _)| !f.is_complete());
        let next_back = &chain.buffers[(chain.cursor + 1) % chain.buffers.len()];
        let busy = if self.submitted_presents.len() >= self.frame_latency as usize {
            self.submitted_presents.front()
        } else if !copy && request.flags & DONOTFLIP == 0 {
            self.submitted_presents
                .iter()
                .find(|(_, _, held)| held.id() == next_back.image.id())
        } else {
            None
        };
        if let Some((_, fence, _)) = busy {
            return if request.flags & DONOTWAIT != 0 {
                Err(Error::WAS_STILL_DRAWING)
            } else {
                Ok(PresentAttempt::Wait(PresentWait {
                    blocked: fence.clone(),
                    hidden,
                }))
            };
        }
        let count = chain
            .history
            .accepted
            .checked_add(1)
            .ok_or(Error::OUT_OF_MEMORY)?;
        self.submitted_presents
            .try_reserve(1)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        let window = request.window(p, self.creation.focus_window);
        match submit(&image, request, window)? {
            Submission::Sent(Some(fence)) => {
                self.submitted_presents
                    .push_back((count, fence, image.clone()))
            }
            Submission::Sent(None) => (),
            Submission::Wait(_) if request.flags & DONOTWAIT != 0 => {
                return Err(Error::WAS_STILL_DRAWING);
            }
            Submission::Wait(fence) => {
                return Ok(PresentAttempt::Wait(PresentWait {
                    blocked: fence,
                    hidden,
                }));
            }
        }
        if !copy && request.flags & DONOTFLIP == 0 {
            let old = back.id();
            chain.cursor = (chain.cursor + 1) % chain.buffers.len();
            if self.targets[0].as_ref().is_some_and(|s| s.id() == old) {
                self.state.replay.clear();
                self.targets[0] = Some(chain.back(0)?.reference(false))
            }
        }
        chain.history.accepted = count;
        Ok(PresentAttempt::Accepted(Presented {
            image,
            count,
            status: PresentStatus::Presented,
        }))
    }
    /// Begin a new display-observation sequence after a compositor or mode transition.
    pub fn display_discontinuity(&mut self) {
        self.chain.history.discontinue(self.chain.history.accepted);
        for extra in self.extra_chains.iter().filter_map(Weak::upgrade) {
            let mut chain = extra.chain.borrow_mut();
            let accepted = chain.history.accepted;
            chain.history.discontinue(accepted);
        }
    }
    pub fn report_display(&mut self, stats: DisplayStats) -> Result<()> {
        self.report_chain_display(None, stats)
    }
    pub fn report_chain_display(
        &mut self,
        extra: Option<&SwapChain>,
        stats: DisplayStats,
    ) -> Result<()> {
        if self.version != Version::D3d9Ex {
            return Err(Error::INVALID_CALL);
        }
        if let Some(c) = extra {
            self.validate(&c.0.handle.life)?;
            c.0.chain.borrow_mut().history.report(stats)
        } else {
            self.chain.history.report(stats)
        }
    }
    pub fn present_stats(&self) -> Result<DisplayStats> {
        self.chain_present_stats(None)
    }
    pub fn chain_present_stats(&self, extra: Option<&SwapChain>) -> Result<DisplayStats> {
        if self.version != Version::D3d9Ex {
            return Err(Error::INVALID_CALL);
        }
        if self.creation.behavior & 0x4000 == 0 {
            return Err(Error::NOT_AVAILABLE);
        }
        if let Some(c) = extra {
            self.validate(&c.0.handle.life)?;
            c.0.chain.borrow().history.statistics(c.parameters())
        } else {
            self.chain.history.statistics(self.params)
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::graphics::PixelFormat;
    #[test]
    fn each_swap_chain_starts_its_own_display_sequence_and_rejects_stale_reset_observations() {
        let mut p = PresentationParameters::windowed(8, 8, PixelFormat::Argb8888);
        p.swap_effect = SwapEffect::FlipEx;
        let mut fullscreen = p;
        fullscreen.windowed = false;
        let f = Factory::new(Version::D3d9Ex);
        assert!(fullscreen.checked(&f).is_ok());
        let mut d = f
            .create_device_on(
                1,
                1,
                DeviceCreation {
                    adapter: 0,
                    device_type: 1,
                    focus_window: 1,
                    behavior: 0x4040,
                },
                p,
                None,
            )
            .unwrap();
        let extra = d.create_additional_swap_chain(p).unwrap();
        d.present_with(PresentRequest::full(), |_, _, _| Ok(None))
            .unwrap();
        for _ in 0..2 {
            d.attempt_present(Some(&extra), PresentRequest::full(), |_, _, _| Ok(None))
                .unwrap();
        }
        assert_eq!((d.last_present_count(), extra.last_present_count()), (1, 2));
        let primary = DisplayStats {
            present_count: 1,
            sync_qpc: 100,
            ..DisplayStats::default()
        };
        let other = DisplayStats {
            present_count: 2,
            sync_qpc: 200,
            ..DisplayStats::default()
        };
        assert_eq!(d.report_display(other), Err(Error::INVALID_CALL));
        d.report_display(primary).unwrap();
        d.report_chain_display(Some(&extra), other).unwrap();
        assert_eq!(d.present_stats(), Err(Error::PRESENT_STATISTICS_DISJOINT));
        assert_eq!(d.present_stats(), Ok(primary));
        assert_eq!(
            d.chain_present_stats(Some(&extra)),
            Err(Error::PRESENT_STATISTICS_DISJOINT)
        );
        assert_eq!(d.chain_present_stats(Some(&extra)), Ok(other));
        d.reset(1, p).unwrap();
        assert_eq!(d.report_display(primary), Err(Error::INVALID_CALL));
        assert_eq!(
            d.report_chain_display(Some(&extra), other),
            Err(Error::INVALID_CALL)
        );
        assert_eq!(d.present_stats(), Err(Error::PRESENT_STATISTICS_DISJOINT));
        assert_eq!(d.present_stats(), Err(Error::NOT_AVAILABLE));
    }
    #[test]
    fn virtual_blank_deadline_and_gamma_are_chain_local() {
        let p = PresentationParameters::windowed(4, 4, PixelFormat::Argb8888);
        let mut d = Factory::new(Version::D3d9Ex)
            .create_device(1, 1, p)
            .unwrap();
        let extra = d.create_additional_swap_chain(p).unwrap();
        let deadline = d.wait_for_vblank(1, 0).unwrap();
        assert_eq!(
            d.raster_status(1, deadline).unwrap(),
            crate::directdraw::ScanPosition::VerticalBlank
        );
        {
            use std::{
                future::Future,
                pin::pin,
                task::{Context, Waker},
            };
            let signal = BlitCompletion::default();
            let mut wait = pin!(d.wait_for_vblank_with(1, 0, |delay| {
                assert_eq!(delay.as_nanos(), u128::from(deadline));
                async {
                    signal.wait().await;
                    Ok(())
                }
            }));
            let mut cx = Context::from_waker(Waker::noop());
            assert!(wait.as_mut().poll(&mut cx).is_pending());
            signal.complete();
            assert_eq!(wait.as_mut().poll(&mut cx), std::task::Poll::Ready(Ok(())));
        }
        let old = d.gamma_ramp(0).unwrap();
        let mut gamma = *old;
        gamma[0][3] = 4321;
        d.set_gamma_ramp(1, 0, &gamma).unwrap();
        assert_eq!(d.gamma_ramp(1).unwrap()[0][3], 4321);
        assert_eq!(d.gamma_ramp(0).unwrap()[0][3], 771);
        d.begin_scene().unwrap();
        d.attempt_present(Some(&extra), PresentRequest::full(), |_, _, _| Ok(None))
            .unwrap();
        assert!(
            d.attempt_present(None, PresentRequest::full(), |_, _, _| panic!())
                .is_err()
        );
    }
    #[test]
    fn blocking_present_resumes_after_its_gpu_receipt() {
        use std::sync::atomic::{AtomicU32, Ordering};
        use std::{
            future::Future,
            pin::pin,
            sync::Arc,
            task::{Context, Poll, Wake, Waker},
        };
        #[derive(Default)]
        struct Guest(AtomicU32);
        impl Wake for Guest {
            fn wake(self: Arc<Self>) {
                self.0.fetch_add(1, Ordering::Relaxed);
            }
        }
        let mut p = PresentationParameters::windowed(4, 4, PixelFormat::Argb8888);
        p.swap_effect = SwapEffect::FlipEx;
        let mut d = Factory::new(Version::D3d9Ex)
            .create_device(1, 1, p)
            .unwrap();
        d.set_maximum_frame_latency(1).unwrap();
        let receipt = BlitCompletion::default();
        d.present_with(PresentRequest::full(), |_, _, _| Ok(Some(receipt.clone())))
            .unwrap();
        let guest = Arc::new(Guest::default());
        let waker = Waker::from(guest.clone());
        let mut context = Context::from_waker(&waker);
        let mut calls = 0;
        {
            let mut pending = pin!(
                d.present_with_wait(None, PresentRequest::full(), |_, _, _| {
                    calls += 1;
                    Ok(None)
                })
            );
            assert!(pending.as_mut().poll(&mut context).is_pending());
            assert!(pending.as_mut().poll(&mut context).is_pending());
            BlitCompletion::default().complete();
            assert_eq!(guest.0.load(Ordering::Relaxed), 0);
            receipt.complete();
            receipt.complete();
            assert_eq!(guest.0.load(Ordering::Relaxed), 1);
            assert!(
                matches!(pending.as_mut().poll(&mut context), Poll::Ready(Ok(frame)) if frame.count == 2)
            );
        }
        assert_eq!(calls, 1);
        assert_eq!(d.last_present_count(), 2);
    }
    #[test]
    fn rotating_single_backbuffer_waits_for_exact_backing_and_stats_need_display_confirmation() {
        let mut p = PresentationParameters::windowed(4, 4, PixelFormat::Argb8888);
        p.swap_effect = SwapEffect::FlipEx;
        let mut d = Factory::new(Version::D3d9Ex)
            .create_device(1, 1, p)
            .unwrap();
        let first = d.back_buffer(0).unwrap();
        assert!(d.back_buffer(1).is_err());
        let fence = BlitCompletion::default();
        let mut issued = 0;
        let result = d
            .present_with(PresentRequest::full(), |image, _, _| {
                assert_eq!(image.id(), first.id());
                issued += 1;
                Ok(Some(fence.clone()))
            })
            .unwrap();
        assert_eq!(result.count, 1);
        let next = d.back_buffer(0).unwrap();
        assert_ne!(next.id(), first.id());
        assert_eq!(issued, 1);
        assert_eq!(d.present_stats(), Err(Error::NOT_AVAILABLE));
        d.creation.behavior |= 0x4000;
        assert_eq!(d.present_stats(), Err(Error::PRESENT_STATISTICS_DISJOINT));
        assert_eq!(d.present_stats(), Err(Error::NOT_AVAILABLE));
        let mut now = PresentRequest::full();
        now.flags = DONOTWAIT;
        assert!(matches!(
            d.attempt_present(None, now, |_, _, _| panic!()),
            Err(Error::WAS_STILL_DRAWING)
        ));
        assert!(matches!(
            d.attempt_present(None, PresentRequest::full(), |_, _, _| panic!()),
            Ok(PresentAttempt::Wait(_))
        ));
        assert_eq!(d.last_present_count(), 1);
        fence.complete();
        assert!(
            d.present_with(PresentRequest::full(), |_, _, _| Err(Error::DEVICE_LOST))
                .is_err()
        );
        assert_eq!(d.last_present_count(), 1);
        assert_eq!(d.back_buffer(0).unwrap().id(), next.id());
        d.present_with(PresentRequest::full(), |_, _, _| Ok(None))
            .unwrap();
        assert_eq!(d.back_buffer(0).unwrap().id(), first.id());
        let stats = DisplayStats {
            present_count: 2,
            present_refresh: 7,
            sync_refresh: 8,
            sync_qpc: 99,
            sync_gpu: 0,
        };
        d.report_display(stats).unwrap();
        assert_eq!(d.present_stats(), Ok(stats))
    }
}
