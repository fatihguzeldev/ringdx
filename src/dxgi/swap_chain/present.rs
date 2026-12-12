use super::{
    Error, OffscreenFrame, Output, Renderer, Result, SwapChain, SwapEffect,
    applied_display_rotation, frame::FrameSnapshots,
};
use crate::graphics::{
    BlitCompletion, FlipPresentation, FlipScrollCopy, FlipUpdate, Image, ImageCopy, Rect,
};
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
pub const PRESENT_DO_NOT_WAIT: u32 = 8;
pub const PRESENT_RESTRICT_TO_OUTPUT: u32 = 0x10;

#[derive(Clone, Copy, Debug)]
pub struct PresentScroll {
    pub destination: Rect,
    pub offset: [i32; 2],
}

#[derive(Clone, Copy, Default)]
pub struct PresentParameters<'a> {
    pub dirty: &'a [Rect],
    pub scroll: Option<PresentScroll>,
}

impl PresentParameters<'_> {
    fn copy_scroll(&self, extent: [u32; 2]) -> Result<Option<(Rect, [u32; 2])>> {
        let bounds = |r: &Rect| {
            r.left < r.right && r.top < r.bottom && r.right <= extent[0] && r.bottom <= extent[1]
        };
        if !self.dirty.iter().all(bounds) {
            return Err(Error::INVALID_CALL);
        }
        let Some(PresentScroll {
            destination,
            offset,
        }) = self.scroll
        else {
            return Ok(None);
        };
        let subtract = |point, delta| {
            u32::try_from(i64::from(point) - i64::from(delta)).map_err(|_| Error::INVALID_CALL)
        };
        let source = Rect {
            left: subtract(destination.left, offset[0])?,
            top: subtract(destination.top, offset[1])?,
            right: subtract(destination.right, offset[0])?,
            bottom: subtract(destination.bottom, offset[1])?,
        };
        if !bounds(&destination) || !bounds(&source) {
            return Err(Error::INVALID_CALL);
        }
        Ok(Some((source, [destination.left, destination.top])))
    }
}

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
    previous: Option<Image>,
}

impl PresentState {
    pub(super) fn reset_buffer_generation(&mut self) {
        self.has_current = false;
        self.previous = None;
        self.frames.scroll_scratch = None;
    }
}

struct Pending {
    owner: Rc<()>,
    generation: u64,
    receipt: BlitCompletion,
    _source: Image,
    _window_lease: Option<Rc<()>>,
    _surface_lease: Option<Rc<dyn std::any::Any>>,
    independent: bool,
}

#[derive(Default)]
pub(in crate::dxgi) struct PendingPresents {
    frames: VecDeque<Pending>,
    admission_change: Option<BlitCompletion>,
}

struct AdmissionLimits {
    slots: usize,
    chain: Option<usize>,
    device: Option<usize>,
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
        limits: AdmissionLimits,
    ) -> Result<Admission> {
        self.retire_completed();
        let mut matching = self
            .frames
            .iter()
            .filter(|frame| frame.generation == generation && Rc::ptr_eq(&frame.owner, owner));
        let occupied = matching.clone().count();
        if occupied >= limits.slots {
            return Ok(Admission::Busy {
                retirement: matching.next().unwrap().receipt.clone(),
                admission_change: None,
            });
        }
        if limits.chain.is_some_and(|limit| occupied >= limit) {
            return Ok(Admission::Busy {
                retirement: matching.next().unwrap().receipt.clone(),
                admission_change: Some(self.admission_change.get_or_insert_default().clone()),
            });
        }
        let mut dependent = self.frames.iter().filter(|frame| !frame.independent);
        if limits
            .device
            .is_some_and(|limit| dependent.clone().count() >= limit)
        {
            return Ok(Admission::Busy {
                retirement: dependent.next().unwrap().receipt.clone(),
                admission_change: Some(self.admission_change.get_or_insert_default().clone()),
            });
        }
        self.frames
            .try_reserve(1)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        Ok(Admission::Ready)
    }

    pub(in crate::dxgi) fn retire_completed(&mut self) {
        self.frames.retain(|frame| !frame.receipt.is_complete());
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
        self.present_inner(
            renderer,
            sync_interval,
            flags,
            PresentParameters::default(),
            false,
        )
        .await
    }

    pub async fn present1(
        &mut self,
        renderer: &mut impl Renderer,
        sync_interval: u32,
        flags: u32,
        parameters: PresentParameters<'_>,
    ) -> Result<PresentStatus> {
        self.present_inner(renderer, sync_interval, flags, parameters, true)
            .await
    }

    async fn present_inner(
        &mut self,
        renderer: &mut impl Renderer,
        sync_interval: u32,
        flags: u32,
        parameters: PresentParameters<'_>,
        versioned: bool,
    ) -> Result<PresentStatus> {
        self.device.check_renderer(renderer)?;
        let flip = self.desc.effect.is_flip();
        let versioned = versioned || flip || self.details.versioned;
        let fullscreen = self.active_fullscreen();
        let mut supported = PRESENT_TEST | PRESENT_DO_NOT_SEQUENCE;
        if versioned {
            supported |= PRESENT_DO_NOT_WAIT;
        }
        if flip {
            supported |= PRESENT_RESTRICT_TO_OUTPUT;
        }
        if flip && fullscreen.is_some() {
            supported |= PRESENT_RESTART;
        }
        if sync_interval > 4
            || flags & !supported != 0
            || flags & PRESENT_RESTRICT_TO_OUTPUT != 0
                && self
                    .restriction
                    .as_ref()
                    .is_none_or(|monitor| !monitor.is_connected())
            || parameters.scroll.is_some() && !flip
            || self.desc.effect == SwapEffect::FlipDiscard
                && (!parameters.dirty.is_empty() || parameters.scroll.is_some())
        {
            return Err(Error::INVALID_CALL);
        }
        let test = flags & PRESENT_TEST != 0;
        if !test && self.fullscreen_resize_required {
            return Err(Error::INVALID_CALL);
        }
        let scroll = parameters
            .copy_scroll([self.desc.width, self.desc.height])?
            .filter(|(source, destination)| [source.left, source.top] != *destination);
        let sequence = flags & PRESENT_DO_NOT_SEQUENCE == 0;
        if !test && !sequence && !self.presentation.has_current {
            return Ok(PresentStatus::Ignored);
        }
        let source = &self.buffers.physical[self.buffers.first.get()];
        if source.leased() {
            return Err(Error::INVALID_CALL);
        }
        let window = match self.output {
            Output::Headless => None,
            Output::Window { handle, extent } => {
                if !flip && extent.contains(&0) {
                    return Ok(PresentStatus::Occluded);
                }
                Some(handle)
            }
        };
        let hidden = (!flip)
            .then(|| window.and_then(|handle| renderer.output_hidden(handle, 0)))
            .flatten();
        if hidden.as_ref().is_some_and(BlitCompletion::is_complete) {
            return Ok(PresentStatus::Occluded);
        }
        if test {
            if let Some(handle) = window {
                renderer
                    .with_present_window(handle, 0, |renderer| {
                        if flip {
                            renderer.validate_flip_target(self.details.alpha_mode)
                        } else {
                            Ok(())
                        }
                    })
                    .map_err(|error| self.device.render_error(error))?;
            }
            return Ok(PresentStatus::Tested);
        }

        let fullscreen = self.active_fullscreen().map(|state| state.monitor.clone());
        let restriction = self
            .restriction
            .as_ref()
            .filter(|_| flags & PRESENT_RESTRICT_TO_OUTPUT != 0);
        let restricted_output = restriction
            .map(|monitor| {
                monitor
                    .presentation_restriction()
                    .ok_or(Error::INVALID_CALL)
            })
            .transpose()?;
        let offscreen = window.is_none();
        let mut sealed = None;

        let partial = !parameters.dirty.is_empty();
        let previous = self.presentation.previous.as_ref();
        let must_seal = offscreen
            || fullscreen.as_ref().is_some_and(|monitor| {
                restriction.is_none_or(|output| output.same_output(monitor))
            })
            || partial
            || versioned
                && (!sequence
                    || self.desc.buffer_count == 1
                    || self.desc.effect == SwapEffect::Discard);
        let mut refresh_window = window.filter(|_| sync_interval != 0 && !flip);
        let independent = self.frame_latency_event().is_some();
        let no_wait = flags & PRESENT_DO_NOT_WAIT != 0;
        if no_wait && refresh_window.is_some() {
            return Err(Error::WAS_STILL_DRAWING);
        }
        let try_history_update = flip
            && partial
            && sequence
            && !offscreen
            && fullscreen.is_none()
            && renderer.supports_flip_history_update();
        let mut update_history = false;
        let mut resolved_partial = None;
        loop {
            if hidden.as_ref().is_some_and(BlitCompletion::is_complete) {
                return Ok(PresentStatus::Occluded);
            }
            if let Some(slots) = &self.buffers.indexed {
                slots[self.buffers.first.get()]
                    .prepare_present(renderer, no_wait)
                    .await?;
            }
            let admission = self.device.presents().prepare(
                &self.presentation.owner,
                self.generation,
                AdmissionLimits {
                    slots: self.desc.buffer_count as usize - usize::from(flip),
                    chain: independent.then(|| self.flip_present_limit()),
                    device: (!independent).then(|| self.device.maximum_frame_latency() as usize),
                },
            )?;
            let (wait, admission_change) = match admission {
                Admission::Busy { .. } if no_wait => return Err(Error::WAS_STILL_DRAWING),
                Admission::Busy {
                    retirement,
                    admission_change,
                } => (Some(retirement), admission_change),
                Admission::Ready if sealed.is_none() && !update_history && must_seal => {
                    let frames = &mut self.presentation.frames;
                    if try_history_update
                        && previous.is_some_and(|image| frames.can_update_history(image))
                    {
                        if let Some((scroll, _)) = scroll {
                            frames
                                .prepare_scroll_scratch(
                                    &self.device,
                                    renderer,
                                    scroll,
                                    source.format(),
                                )
                                .await?;
                        }
                        update_history = true;
                    } else {
                        sealed = Some(
                            frames
                                .allocate(&self.device, renderer, source, offscreen)
                                .await?,
                        );
                    }
                    continue;
                }
                Admission::Ready
                    if resolved_partial.is_none()
                        && partial
                        && previous.is_some()
                        && source.sample_count() > 1 =>
                {
                    resolved_partial = Some(
                        self.presentation
                            .frames
                            .allocate(&self.device, renderer, source, false)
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
        let displayed = if update_history {
            previous.unwrap()
        } else if let Some(image) = &sealed {
            let copy = if partial && let Some(previous) = previous {
                let mut copies = Vec::new();
                copies
                    .try_reserve_exact(2 + parameters.dirty.len())
                    .map_err(|_| Error::OUT_OF_MEMORY)?;
                copies.push(ImageCopy {
                    source: previous,
                    region: previous.bounds(),
                    destination: [0, 0],
                });
                if let Some((region, destination)) = scroll {
                    copies.push(ImageCopy {
                        source: previous,
                        region,
                        destination,
                    });
                }
                let dirty_source = if let Some(resolved) = &resolved_partial {
                    renderer
                        .resolve_color(source, resolved)
                        .map_err(|error| self.device.render_error(error))?;
                    resolved
                } else {
                    source
                };
                copies.extend(parameters.dirty.iter().map(|region| ImageCopy {
                    source: dirty_source,
                    region: *region,
                    destination: [region.left, region.top],
                }));
                renderer.copy_image_regions(image, &copies)
            } else if source.sample_count() == 1 {
                renderer.copy_rect(source, source.bounds(), image, 0, 0)
            } else {
                renderer.resolve_color(source, image)
            };
            copy.map_err(|error| self.device.render_error(error))?;
            image
        } else {
            source
        };
        let rotation = self.active_fullscreen().map_or(0, |state| {
            applied_display_rotation(self.details.flags, state.rotation)
        });
        let rotation = if flip {
            1 + (rotation.max(1) - 1 + self.rotation - 1) % 4
        } else {
            rotation
        };
        let result = if let Some(handle) = window {
            let gamma = fullscreen
                .as_ref()
                .and_then(|monitor| monitor.gamma(&self.device));
            if flip {
                renderer.with_present_window(handle, 0, |renderer| {
                    let metadata = FlipPresentation {
                        interval: sync_interval as u8,
                        restart: flags & PRESENT_RESTART != 0,
                        rotation,
                        gamma: gamma.as_ref(),
                        restricted_output: restricted_output.as_ref(),
                        layout: self.presentation_transform(),
                        statistics: self.presentation_statistics(),
                        window_lease: self.buffers.window_lease.as_ref(),
                        surface_lease: self.surface_lease.as_ref(),
                        background: self.background,
                        alpha: self.details.alpha_mode,
                        scaling: self.details.scaling_mode,
                    };
                    if update_history {
                        let scroll = scroll.map(|(source, destination)| FlipScrollCopy {
                            source,
                            destination,
                            scratch: self.presentation.frames.scroll_scratch.as_ref().unwrap(),
                        });
                        renderer
                            .present_updated_flip_image(
                                displayed,
                                FlipUpdate {
                                    source,
                                    dirty: parameters.dirty,
                                    scroll,
                                },
                                metadata,
                            )
                            .map(Some)
                    } else {
                        renderer.present_flip_image(displayed, metadata)
                    }
                })
            } else {
                renderer.with_present_window(handle, 0, |renderer| {
                    renderer.present_display_image(displayed, rotation, gamma.as_ref())?;
                    renderer.blit_completion()
                })
            }
        } else {
            renderer
                .submit_pending()
                .and_then(|()| renderer.blit_completion())
        };
        let receipt = result.map_err(|error| self.device.render_error(error))?;
        self.device.check_live()?;
        if let Some(pending) = receipt.as_ref().filter(|receipt| !receipt.is_complete()) {
            if let Some(queue) = self.present_queue() {
                queue.track_present(pending);
            }
            self.device.presents().frames.push_back(Pending {
                owner: self.presentation.owner.clone(),
                generation: self.generation,
                receipt: pending.clone(),
                _source: displayed.clone(),
                _window_lease: self.buffers.window_lease.clone(),
                _surface_lease: self
                    .surface_lease
                    .as_ref()
                    .filter(|_| !renderer.retains_flip_surface())
                    .cloned(),
                independent,
            });
        }
        if sequence {
            self.buffers.rotate();
        }
        self.presentation.has_current = true;
        self.presentation.accepted = self.presentation.accepted.wrapping_add(1);
        if let Some(monitor) = fullscreen {
            let scanout = restriction
                .is_none_or(|output| output.same_output(&monitor) && output.is_connected())
                .then_some((displayed, rotation));
            monitor.publish_frame(&self.device, scanout);
        }
        if versioned && !update_history {
            self.presentation.previous = Some(displayed.clone());
        }
        if flip {
            self.publish_flip_latency(receipt.as_ref());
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
