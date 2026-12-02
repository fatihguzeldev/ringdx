use super::{Error, Output, Renderer, Result, SwapChain};
use crate::graphics::BlitCompletion;
use std::{collections::VecDeque, rc::Rc};

pub const PRESENT_TEST: u32 = 1;
pub const PRESENT_DO_NOT_SEQUENCE: u32 = 2;
pub const PRESENT_RESTART: u32 = 4;

const DEVICE_FRAME_LIMIT: usize = 3;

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
    accepted: u32,
    pub(super) has_current: bool,
}

struct Pending {
    owner: Rc<()>,
    generation: u64,
    receipt: BlitCompletion,
}

#[derive(Default)]
pub(in crate::dxgi) struct PendingPresents(VecDeque<Pending>);

impl PendingPresents {
    fn prepare(
        &mut self,
        owner: &Rc<()>,
        generation: u64,
        capacity: usize,
    ) -> Result<Option<BlitCompletion>> {
        self.0.retain(|frame| !frame.receipt.is_complete());
        if self.0.len() == DEVICE_FRAME_LIMIT {
            return Ok(self.0.front().map(|frame| frame.receipt.clone()));
        }
        let mut matching = self
            .0
            .iter()
            .filter(|frame| frame.generation == generation && Rc::ptr_eq(&frame.owner, owner));
        if matching.clone().count() >= capacity {
            return Ok(matching.next().map(|frame| frame.receipt.clone()));
        }
        self.0.try_reserve(1).map_err(|_| Error::OUT_OF_MEMORY)?;
        Ok(None)
    }

    pub(in crate::dxgi) fn clear(&mut self) {
        self.0.clear();
    }
}

impl SwapChain {
    pub fn present_count(&self) -> u32 {
        self.presentation.accepted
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

        let mut refresh_window = window.filter(|_| sync_interval != 0);
        loop {
            let receipt = self.device.presents().prepare(
                &self.presentation.owner,
                self.generation,
                self.desc.buffer_count as usize,
            )?;
            let wait = if receipt.is_some() {
                receipt
            } else if let Some(handle) = refresh_window.take() {
                let deadline = renderer.with_present_window(handle, 0, |renderer| {
                    renderer.next_display_refresh(sync_interval as u8)
                });
                deadline.map_err(|error| self.device.render_error(error))?
            } else {
                break;
            };
            if let Some(wait) = wait {
                self.device
                    .loss()
                    .while_live(async {
                        if let Some(hidden) = &hidden {
                            wait.wait_or(hidden).await;
                        } else {
                            wait.wait().await;
                        }
                    })
                    .await
                    .map_err(|error| self.device.render_error(error))?;
            }
            if hidden.as_ref().is_some_and(BlitCompletion::is_complete) {
                return Ok(PresentStatus::Occluded);
            }
        }
        self.device.check_live()?;
        if source.leased() {
            return Err(Error::INVALID_CALL);
        }
        let result = if let Some(handle) = window {
            renderer.with_present_window(handle, 0, |renderer| {
                renderer.present_image(source)?;
                renderer.blit_completion()
            })
        } else {
            renderer
                .submit_pending()
                .and_then(|()| renderer.blit_completion())
        };
        let receipt = result.map_err(|error| self.device.render_error(error))?;
        self.device.check_live()?;
        if let Some(receipt) = receipt.filter(|receipt| !receipt.is_complete()) {
            self.device.presents().0.push_back(Pending {
                owner: self.presentation.owner.clone(),
                generation: self.generation,
                receipt,
            });
        }
        if sequence {
            self.buffers.rotate();
        }
        self.presentation.has_current = true;
        self.presentation.accepted = self.presentation.accepted.wrapping_add(1);
        Ok(PresentStatus::Presented)
    }
}
