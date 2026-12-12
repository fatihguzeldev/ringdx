use super::{CommandQueue, Device, Error, HashMap, Renderer, Result, d3d12};
use crate::{
    direct3d::{
        d3d12::interop::Resource,
        programmed::{
            Buffer, Pool, ResourceRef, Surface, TextureBinding, TextureKind,
            resources::{Life, SurfaceParent},
        },
    },
    graphics::modern::BufferMemory,
};
use std::{cell::RefCell, rc::Rc};

#[derive(Clone)]
pub enum Underlying {
    Texture(d3d12::Texture),
    Buffer(d3d12::Buffer),
}

pub(crate) struct Bridge {
    pub(crate) queue: CommandQueue,
    active: RefCell<HashMap<u64, Lease>>,
}

impl Bridge {
    pub(crate) fn new(queue: CommandQueue) -> Box<Self> {
        Box::new(Self {
            queue,
            active: RefCell::default(),
        })
    }

    pub(crate) fn busy(&self) -> bool {
        !self.active.borrow().is_empty()
    }
}

// One shared state and descriptor for a texture and its level-zero surface.
pub(crate) struct View {
    domain: u64,
    resource: Resource,
    owner: CommandQueue,
    memory: Option<BufferMemory>,
}

impl Drop for View {
    fn drop(&mut self) {
        self.resource
            .release(self.domain, d3d12::ResourceState::COMMON);
    }
}

struct Lease {
    life: Rc<Life>,
    source: Source,
    destination: CommandQueue,
}

impl Drop for Lease {
    fn drop(&mut self) {
        if let Some(view) = self.life.interop.get()
            && view.resource.checked_out()
        {
            view.resource.cancel_checkout();
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Source {
    Surface(u64),
    Texture,
    Buffer,
}

fn identity(resource: ResourceRef<'_>) -> Result<(&Rc<Life>, Source)> {
    match resource {
        ResourceRef::Surface(s) => Ok((&s.handle.life, Source::Surface(s.id()))),
        ResourceRef::Texture(t) => Ok((&t.handle.life, Source::Texture)),
        ResourceRef::Buffer(b) => Ok((&b.handle.life, Source::Buffer)),
        ResourceRef::Mono(_) => Err(Error::INVALID_CALL),
    }
}

fn error(code: d3d12::Error) -> Error {
    match code {
        d3d12::Error::OUT_OF_MEMORY => Error::OUT_OF_MEMORY,
        d3d12::Error::DEVICE_REMOVED => Error::DEVICE_REMOVED,
        d3d12::Error::WAS_STILL_DRAWING => Error::WAS_STILL_DRAWING,
        _ => Error::INVALID_CALL,
    }
}

impl Life {
    pub(crate) fn check_interop(&self) -> Result<()> {
        if let Some(view) = self.interop.get() {
            view.resource.check_access().map_err(error)?;
            if view.owner.has_pending_work() {
                return Err(Error::WAS_STILL_DRAWING);
            }
        }
        Ok(())
    }

    pub(crate) fn interop_memory(&self) -> Option<&BufferMemory> {
        self.interop.get()?.memory.as_ref()
    }
}

impl Buffer {
    /// Explicitly satisfy a CPU read of an externally written vertex/index buffer.
    pub async fn synchronize_9on12(&self, renderer: &mut impl Renderer) -> Result<()> {
        let Some(memory) = self.life().interop_memory() else {
            return Ok(());
        };
        self.life().check_interop()?;
        if memory.cpu_contents().is_none() {
            renderer.synchronize_modern_buffer(memory).await?;
            self.life().check_interop()?;
        }
        self.refresh_interop()
    }

    pub(crate) fn refresh_interop(&self) -> Result<()> {
        self.life().check_interop()?;
        if let Some(memory) = self.life().interop_memory() {
            self.replace_snapshot(memory.cpu_contents().ok_or(Error::WAS_STILL_DRAWING)?);
        }
        Ok(())
    }
}

impl View {
    fn create(resource: ResourceRef<'_>, queue: &CommandQueue, domain: u64) -> Result<Self> {
        let device = queue.device();
        let texture = |surface: &Surface| {
            if surface.image.sample_count() != 1 || surface.image.leased() {
                return Err(Error::INVALID_CALL);
            }
            let view = device
                .import_interop_texture(surface.image.clone())
                .map_err(error)?;
            Ok(Self {
                domain,
                owner: queue.clone(),
                resource: Resource::Texture(view),
                memory: None,
            })
        };
        let compatible = |t: &crate::direct3d::programmed::Texture| {
            t.kind == TextureKind::Texture2D && t.level_count() == 1
        };
        match resource {
            ResourceRef::Texture(t) if compatible(t) => texture(&t.levels[0][0]),
            ResourceRef::Surface(s) => {
                if let Some(SurfaceParent::Texture(parent)) = s.parent.as_deref()
                    && !compatible(parent)
                {
                    return Err(Error::INVALID_CALL);
                }
                texture(s)
            }
            ResourceRef::Buffer(b) => {
                let memory = BufferMemory::new(b.snapshot()?);
                let view = device
                    .import_interop_buffer(memory.clone())
                    .map_err(error)?;
                Ok(Self {
                    domain,
                    owner: queue.clone(),
                    resource: Resource::Buffer(view),
                    memory: Some(memory),
                })
            }
            _ => Err(Error::INVALID_CALL),
        }
    }
}

impl Device {
    pub fn prepare_9on12(&self, renderer: &mut impl Renderer) -> Result<()> {
        if let Some(bridge) = &self.bridge {
            bridge.queue.prepare_present(renderer).map_err(error)?;
        }
        Ok(())
    }

    pub(crate) fn check_draw_interop(&self) -> Result<()> {
        let Some(bridge) = &self.bridge else {
            return Ok(());
        };
        if bridge.queue.has_pending_work() {
            return Err(Error::WAS_STILL_DRAWING);
        }
        if bridge.busy() {
            for s in self.targets.iter().flatten() {
                s.life().check_interop()?;
            }
            for b in self.state.streams.iter().flatten() {
                b.buffer.life().check_interop()?;
            }
            if let Some((indices, _)) = &self.state.indices {
                indices.life().check_interop()?;
            }
            for texture in self.state.textures.iter().flatten() {
                if let TextureBinding::Color(t) = texture {
                    t.life().check_interop()?;
                }
            }
        }
        Ok(())
    }

    pub fn unwrap_underlying_resource(
        &self,
        renderer: &mut impl Renderer,
        resource: ResourceRef<'_>,
        destination: &CommandQueue,
    ) -> Result<Underlying> {
        self.live()?;
        let bridge = self.bridge.as_ref().ok_or(Error::INVALID_CALL)?;
        if destination.kind() != d3d12::QueueType::Direct
            || !destination.device().same_object(bridge.queue.device())
        {
            return Err(Error::INVALID_CALL);
        }
        let (life, source) = identity(resource)?;
        if life.pool != Pool::Default || life.shared.get().is_some() || life.leases.get() != 0 {
            return Err(Error::INVALID_CALL);
        }
        // Validate identity and ownership before driving the queue. A prior
        // return wait may have become ready since the last D3D9 access.
        if let Err(status) = self.validate(life)
            && status != Error::WAS_STILL_DRAWING
        {
            return Err(status);
        }
        self.prepare_9on12(renderer)?;
        if life.interop.get().is_none() {
            let view = View::create(resource, &bridge.queue, life.id)?;
            // Returning a resource must revoke all previously published explicit
            // views. Keep the D3D9 owner's generation until its source retires.
            view.resource.acquire(life.id, d3d12::ResourceState::COMMON);
            life.interop.set(view).map_err(|_| Error::INVALID_CALL)?;
        }
        let view = life.interop.get().unwrap();
        renderer.submit_pending()?;
        let receipt = renderer.blit_completion()?;
        self.validate(life)?;
        let mut active = bridge.active.borrow_mut();
        active.try_reserve(1).map_err(|_| Error::OUT_OF_MEMORY)?;
        view.resource.checkout(destination).map_err(error)?;
        if let Some(receipt) = receipt.filter(|r| !r.is_complete()) {
            destination.track_present(&receipt);
        }
        active.insert(
            life.id,
            Lease {
                life: life.clone(),
                source,
                destination: destination.clone(),
            },
        );
        Ok(match &view.resource {
            Resource::Buffer(b) => Underlying::Buffer(b.clone()),
            Resource::Texture(t) => Underlying::Texture(t.clone()),
        })
    }

    pub fn return_underlying_resource(
        &self,
        renderer: &mut impl Renderer,
        resource: ResourceRef<'_>,
        waits: &[(&d3d12::Fence, u64)],
    ) -> Result<()> {
        self.live()?;
        let bridge = self.bridge.as_ref().ok_or(Error::INVALID_CALL)?;
        let (life, source) = identity(resource)?;
        let destination = bridge
            .active
            .borrow()
            .get(&life.id)
            .filter(|lease| lease.source == source && Rc::ptr_eq(&lease.life, life))
            .ok_or(Error::INVALID_CALL)?
            .destination
            .clone();
        if waits
            .iter()
            .any(|(f, _)| !f.device().same_object(bridge.queue.device()))
        {
            return Err(Error::INVALID_CALL);
        }
        destination.prepare_present(renderer).map_err(error)?;
        let view = life.interop.get().ok_or(Error::INVALID_CALL)?;
        view.resource
            .return_underlying(&bridge.queue, waits)
            .map_err(error)?;
        bridge.active.borrow_mut().remove(&life.id);
        Ok(())
    }

    pub(crate) fn cancel_9on12(&self, resource: ResourceRef<'_>) {
        if let Some(bridge) = &self.bridge
            && let Ok((life, _)) = identity(resource)
        {
            if let Some(view) = life.interop.get() {
                // Output publication failed before the caller could use the
                // resource. Restore D3D9 exclusivity without queuing any work.
                let _ = view.resource.return_underlying(&bridge.queue, &[]);
            }
            bridge.active.borrow_mut().remove(&life.id);
        }
    }
}
