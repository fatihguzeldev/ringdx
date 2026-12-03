use super::{Error, Host, InterfaceRef, Object, Process, Result, Texture2D, memory::Arguments};
use crate::{
    direct3d11::{KeyedMutex, PendingKeyedAcquire},
    dxgi,
    graphics::Renderer,
};
use std::{
    future::{Future, pending},
    pin::Pin,
};

type Deadline = Pin<Box<dyn Future<Output = ()>>>;

pub(super) struct GuestAcquire {
    status: dxgi::Result<()>,
    wait: Option<PendingKeyedAcquire>,
    deadline: Option<Deadline>,
}

impl GuestAcquire {
    pub(super) async fn wait(self) -> Result<u64> {
        self.status?;
        if let Some(wait) = self.wait {
            match self.deadline {
                Some(deadline) => wait.wait(deadline).await?,
                None => wait.wait(pending()).await?,
            }
        }
        Ok(0)
    }
}

impl Process {
    pub(super) async fn dxgi_keyed_call(
        &mut self,
        host: &mut impl Host,
        renderer: &mut impl Renderer,
        reference: InterfaceRef,
        texture: Texture2D,
        slot: u32,
        args: Arguments<'_>,
    ) -> Result<u64> {
        match slot {
            6 | 7 => {
                self.dxgi_resource_call(host, reference, Object::Texture2D(texture), slot, args)
            }
            8 => {
                Self::prepare_dxgi_keyed_wait(host, &texture, args)?
                    .wait()
                    .await
            }
            9 => {
                args.count(1)?;
                let mutex = mutex(&texture)?;
                mutex.release(renderer, args[0])?;
                Ok(0)
            }
            _ => Err(super::NOT_IMPLEMENTED),
        }
    }

    pub(super) fn prepare_dxgi_keyed_wait(
        host: &impl Host,
        texture: &Texture2D,
        args: Arguments<'_>,
    ) -> Result<GuestAcquire> {
        args.count(2)?;
        let mutex = mutex(texture)?;
        let key = args[0];
        let milliseconds = args.u32(1);
        let (status, wait, deadline) = match milliseconds {
            0 => (mutex.try_acquire(key), None, None),
            _ => match mutex.begin_acquire(key) {
                Err(error) => (Err(error), None, None),
                Ok(None) => (Ok(()), None, None),
                Ok(Some(wait)) => {
                    let deadline: Option<Deadline> = (milliseconds != u32::MAX)
                        .then(|| host.dxgi_timeout(milliseconds))
                        .transpose()?
                        .map(|timer| Box::pin(timer) as Deadline);
                    (Ok(()), Some(wait), deadline)
                }
            },
        };
        Ok(GuestAcquire {
            status,
            wait,
            deadline,
        })
    }
}

fn mutex(texture: &Texture2D) -> Result<KeyedMutex> {
    texture.keyed_mutex().ok_or(Error(0x8000_4005))
}
