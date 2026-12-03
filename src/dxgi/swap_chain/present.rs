use super::{
    Error, NONPREROTATED, OffscreenFrame, Output, Renderer, Result, SwapChain,
    frame::FrameSnapshots,
};
use crate::graphics::{BlitCompletion, Image};
use std::{
    collections::VecDeque,
    future::{Future, poll_fn},
    pin::pin,
    rc::Rc,
    task::Poll,
};

pub const PRESENT_TEST: u32 = 1;
pub const PRESENT_DO_NOT_SEQUENCE: u32 = 2;
pub const PRESENT_RESTART: u32 = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PresentStatus {
    Presented,
    Tested,
    Ignored,
    Occluded,
}

#[derive(Default)]
pub(super) struct PresentState {
    owner: Rc<()>,
    accepted: u64,
    pub(super) has_current: bool,
    frames: FrameSnapshots,
}

struct Pending {
    owner: Rc<()>,
    generation: u64,
    receipt: BlitCompletion,
    _source: Image,
}

#[derive(Default)]
pub(in crate::dxgi) struct PendingPresents {
    frames: VecDeque<Pending>,
    admission_change: Option<BlitCompletion>,
}

enum Admission {
    Ready,
    Busy {
        retirement: BlitCompletion,
        admission_change: Option<BlitCompletion>,
    },
}

impl PendingPresents {
    fn prepare(
        &mut self,
        owner: &Rc<()>,
        generation: u64,
        capacity: usize,
        device_limit: usize,
    ) -> Result<Admission> {
        self.frames.retain(|frame| !frame.receipt.is_complete());
        let mut matching = self
            .frames
            .iter()
            .filter(|frame| frame.generation == generation && Rc::ptr_eq(&frame.owner, owner));
        if matching.clone().count() >= capacity {
            return Ok(Admission::Busy {
                retirement: matching.next().unwrap().receipt.clone(),
                admission_change: None,
            });
        }
        if self.frames.len() >= device_limit {
            return Ok(Admission::Busy {
                retirement: self.frames.front().unwrap().receipt.clone(),
                admission_change: Some(self.admission_change.get_or_insert_default().clone()),
            });
        }
        self.frames
            .try_reserve(1)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        Ok(Admission::Ready)
    }

    pub(in crate::dxgi) fn take_admission_change(&mut self) -> Option<BlitCompletion> {
        self.admission_change.take()
    }

    pub(in crate::dxgi) fn clear(&mut self) {
        self.frames.clear();
        self.admission_change = None;
    }
}

impl SwapChain {
    pub fn present_count(&self) -> u32 {
        self.presentation.accepted as u32
    }

    pub fn offscreen_frame(&mut self) -> Result<Option<OffscreenFrame>> {
        if let Err(error) = self.device.check_live() {
            self.presentation.frames = FrameSnapshots::default();
            return Err(error);
        }
        Ok(self.presentation.frames.completed())
    }

    pub async fn present(
        &mut self,
        renderer: &mut impl Renderer,
        sync_interval: u32,
        flags: u32,
    ) -> Result<PresentStatus> {
        self.device.check_renderer(renderer)?;
        // Restart has no eligible effect in the windowed blt profile.
        if sync_interval > 4 || flags & !(PRESENT_TEST | PRESENT_DO_NOT_SEQUENCE) != 0 {
            return Err(Error::INVALID_CALL);
        }
        let test = flags & PRESENT_TEST != 0;
        let sequence = flags & PRESENT_DO_NOT_SEQUENCE == 0;
        if !test && !sequence && !self.presentation.has_current {
            return Ok(PresentStatus::Ignored);
        }
        let source = self.buffers.image(0);
        if source.leased() {
            return Err(Error::INVALID_CALL);
        }
        let window = match self.output {
            Output::Headless => None,
            Output::Window { handle, extent } => {
                if extent.contains(&0) {
                    return Ok(PresentStatus::Occluded);
                }
                Some(handle)
            }
        };
        let hidden = window.and_then(|handle| renderer.output_hidden(handle, 0));
        if hidden.as_ref().is_some_and(BlitCompletion::is_complete) {
            return Ok(PresentStatus::Occluded);
        }
        if test {
            if let Some(handle) = window {
                renderer
                    .with_present_window(handle, 0, |_| Ok(()))
                    .map_err(|error| self.device.render_error(error))?;
            }
            return Ok(PresentStatus::Tested);
        }

        let fullscreen = self.active_fullscreen().map(|state| state.monitor.clone());
        let offscreen = window.is_none();
        let mut sealed = None;

        let mut refresh_window = window.filter(|_| sync_interval != 0);
        loop {
            if hidden.as_ref().is_some_and(BlitCompletion::is_complete) {
                return Ok(PresentStatus::Occluded);
            }
            let admission = self.device.presents().prepare(
                &self.presentation.owner,
                self.generation,
                self.desc.buffer_count as usize,
                self.device.maximum_frame_latency() as usize,
            )?;
            let (wait, admission_change) = match admission {
                Admission::Busy {
                    retirement,
                    admission_change,
                } => (Some(retirement), admission_change),
                Admission::Ready if sealed.is_none() && (offscreen || fullscreen.is_some()) => {
                    sealed = Some(
                        self.presentation
                            .frames
                            .allocate(&self.device, renderer, source, offscreen)
                            .await?,
                    );
                    continue;
                }
                Admission::Ready => match refresh_window.take() {
                    Some(handle) => (
                        renderer
                            .with_present_window(handle, 0, |renderer| {
                                renderer.next_display_refresh(sync_interval as u8)
                            })
                            .map_err(|error| self.device.render_error(error))?,
                        None,
                    ),
                    None => break,
                },
            };
            if let Some(wait) = wait {
                self.device
                    .loss()
                    .while_live(wait_for_present(
                        &wait,
                        hidden.as_ref(),
                        admission_change.as_ref(),
                    ))
                    .await
                    .map_err(|error| self.device.render_error(error))?;
            }
        }
        self.device.check_live()?;
        if source.leased() {
            return Err(Error::INVALID_CALL);
        }
        let fullscreen = fullscreen.filter(|_| self.active_fullscreen().is_some());
        let displayed = if let Some(image) = &sealed {
            let copy = if source.sample_count() == 1 {
                renderer.copy_rect(source, source.bounds(), image, 0, 0)
            } else {
                renderer.resolve_color(source, image)
            };
            copy.map_err(|error| self.device.render_error(error))?;
            image
        } else {
            source
        };
        let result = if let Some(handle) = window {
            let gamma = fullscreen
                .as_ref()
                .and_then(|monitor| monitor.gamma(&self.device));
            let rotation = if self.details.flags & NONPREROTATED == 0 {
                self.active_fullscreen().map_or(0, |state| state.rotation)
            } else {
                0
            };
            renderer.with_present_window(handle, 0, |renderer| {
                renderer.present_display_image(displayed, rotation, gamma.as_ref())?;
                renderer.blit_completion()
            })
        } else {
            renderer
                .submit_pending()
                .and_then(|()| renderer.blit_completion())
        };
        let receipt = result.map_err(|error| self.device.render_error(error))?;
        self.device.check_live()?;
        if let Some(pending) = receipt.as_ref().filter(|receipt| !receipt.is_complete()) {
            self.device.presents().frames.push_back(Pending {
                owner: self.presentation.owner.clone(),
                generation: self.generation,
                receipt: pending.clone(),
                _source: displayed.clone(),
            });
        }
        if sequence {
            self.buffers.rotate();
        }
        self.presentation.has_current = true;
        self.presentation.accepted = self.presentation.accepted.wrapping_add(1);
        if let Some(monitor) = fullscreen {
            monitor.publish_frame(&self.device, displayed);
        }
        if let Some(image) = sealed.filter(|_| offscreen) {
            self.presentation.frames.publish(
                &self.device,
                self.presentation.accepted,
                image,
                receipt,
            );
        }
        Ok(PresentStatus::Presented)
    }
}

async fn wait_for_present(
    retirement: &BlitCompletion,
    hidden: Option<&BlitCompletion>,
    admission_change: Option<&BlitCompletion>,
) {
    let mut retirement = pin!(retirement.wait());
    let mut hidden = pin!(hidden.map(BlitCompletion::wait));
    let mut change = pin!(admission_change.map(BlitCompletion::wait));
    poll_fn(|context| {
        if retirement.as_mut().poll(context).is_ready()
            || hidden
                .as_mut()
                .as_pin_mut()
                .is_some_and(|wait| wait.poll(context).is_ready())
            || change
                .as_mut()
                .as_pin_mut()
                .is_some_and(|wait| wait.poll(context).is_ready())
        {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    })
    .await
}
