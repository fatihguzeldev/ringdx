use super::{
    Error, Factory, Renderer, ResizeBuffers, Result, SwapChain, SwapChainDesc, SwapChainDetails,
};
use crate::direct3d::d3d12::{BackBufferState, CommandQueue, QueueType};

pub(super) struct Slot {
    pub(super) state: BackBufferState,
    pub(super) queue: CommandQueue,
}

impl Slot {
    pub(super) fn prepare(
        creation: &CommandQueue,
        count: u32,
        masks: Option<&[u32]>,
        queues: Option<&[CommandQueue]>,
    ) -> Result<Vec<Self>> {
        let count = count as usize;
        if masks.is_some_and(|m| m.len() != count || m.iter().any(|&mask| mask > 1))
            || queues.is_some_and(|q| {
                q.len() != count
                    || q.iter().any(|queue| {
                        queue.kind() != QueueType::Direct
                            || !creation.device().same_object(queue.device())
                    })
            })
        {
            return Err(Error::INVALID_CALL);
        }
        let mut slots = Vec::new();
        slots
            .try_reserve_exact(count)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        slots.extend((0..count).map(|i| Slot {
            queue: queues.map_or(creation, |queues| &queues[i]).clone(),
            state: BackBufferState::default(),
        }));
        Ok(slots)
    }

    pub(super) async fn prepare_present(
        &self,
        renderer: &mut impl Renderer,
        no_wait: bool,
    ) -> Result<()> {
        loop {
            match self.queue.prepare_present(renderer).map_err(Error::from) {
                Err(Error::WAS_STILL_DRAWING) if !no_wait => {
                    self.queue.device().queue_progress().await?
                }
                result => {
                    result?;
                    break;
                }
            }
        }
        if !self.state.is_presentable() {
            return Err(Error::INVALID_CALL);
        }
        Ok(())
    }
}

impl Factory {
    pub async fn create_swap_chain_for_queue(
        &self,
        queue: &CommandQueue,
        renderer: &mut impl Renderer,
        desc: SwapChainDesc,
    ) -> Result<SwapChain> {
        self.create_for_queue_with_details(
            queue,
            renderer,
            desc,
            SwapChainDetails {
                versioned: true,
                ..Default::default()
            },
        )
        .await
    }

    pub(crate) async fn create_for_queue_with_details(
        &self,
        queue: &CommandQueue,
        renderer: &mut impl Renderer,
        desc: SwapChainDesc,
        details: SwapChainDetails,
    ) -> Result<SwapChain> {
        if !desc.effect.is_flip() || queue.kind() != QueueType::Direct {
            return Err(Error::INVALID_CALL);
        }
        self.create_chain(
            queue.device().dxgi_device(),
            renderer,
            desc,
            details,
            Some(queue),
        )
        .await
    }
}

impl SwapChain {
    pub fn present_queue(&self) -> Option<&CommandQueue> {
        self.buffers
            .indexed
            .as_ref()
            .map(|slots| &slots[self.buffers.first.get()].queue)
    }

    pub async fn resize_buffers1(
        &mut self,
        renderer: &mut impl Renderer,
        request: ResizeBuffers,
        masks: Option<&[u32]>,
        queues: Option<&[CommandQueue]>,
    ) -> Result<()> {
        self.resize_buffers1_with_flags(renderer, request, self.details.flags, masks, queues)
            .await
    }

    pub(crate) async fn resize_buffers1_with_flags(
        &mut self,
        renderer: &mut impl Renderer,
        request: ResizeBuffers,
        flags: u32,
        masks: Option<&[u32]>,
        queues: Option<&[CommandQueue]>,
    ) -> Result<()> {
        if self.creation_queue.is_none() {
            return Err(Error::INVALID_CALL);
        }
        self.replace_buffers(renderer, request, flags, masks, queues)
            .await
    }

    pub async fn resize_buffers2(
        &mut self,
        renderer: &mut impl Renderer,
        request: ResizeBuffers,
        flags: u32,
        masks: Option<&[u32]>,
        queues: Option<&[CommandQueue]>,
        color_space: u32,
    ) -> Result<()> {
        let next = SwapChainDesc {
            format: request.format.unwrap_or(self.desc.format),
            ..self.desc
        };
        if next.check_color_space_support(color_space)? == 0 {
            return Err(Error::INVALID_CALL);
        }
        self.replace_buffers(renderer, request, flags, masks, queues)
            .await
    }
}
