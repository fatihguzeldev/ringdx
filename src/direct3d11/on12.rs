//! D3D11On12 adds interfaces to one D3D11 device. The D3D12 device and
//! queues remain the sole owners of execution and physical resource state.
use super::{
    Buffer, BufferBind, BufferDesc, BufferLayout, BufferUsage, Texture2D, Texture2DDesc, Texture3D,
    TextureBind, TextureResource, TextureStorage, TextureUsage,
    texture::{GENERATE_MIPS, RESOURCE_CLAMP, TEXTURE_CUBE},
};
use super::{Device, Error, FeatureLevel, Result};
use crate::{
    direct3d::d3d12::{self, CommandQueue, QueueType},
    graphics::{BlitCompletion, Renderer, modern::BufferMemory},
};
use d3d12::{
    ResourceState,
    interop::{Resource, WrappedTiles},
};
use std::{
    cell::{Cell, OnceCell, RefCell},
    collections::{HashMap, HashSet},
    rc::{Rc, Weak},
};

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
enum Key {
    Image(u64),
    Placed(usize),
    Buffer(u64),
}
type Leases = RefCell<HashMap<Key, Weak<Wrapped>>>;

pub(super) struct Bridge {
    queues: Vec<CommandQueue>,
    leases: Rc<Leases>,
    tiles: Rc<WrappedTiles>,
    releases: RefCell<Vec<Rc<Wrapped>>>,
}

impl Bridge {
    pub(super) fn new(
        device: &d3d12::Device,
        renderer: &impl Renderer,
        queues: &[CommandQueue],
        mask: u32,
    ) -> Result<Self> {
        device.dxgi_device().check_renderer(renderer)?;
        if mask > 1 {
            return Err(Error::INVALID_ARGUMENT);
        }
        let mut lanes = Vec::new();
        lanes
            .try_reserve_exact(queues.len().max(1))
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        if queues.is_empty() {
            lanes.push(device.create_command_queue(QueueType::Direct, 0, mask)?);
        } else {
            let mut seen = HashSet::new();
            seen.try_reserve(queues.len())
                .map_err(|_| Error::OUT_OF_MEMORY)?;
            for queue in queues {
                if queue.kind() != QueueType::Direct
                    || !device.same_object(queue.device())
                    || !seen.insert(queue.lane_id())
                {
                    return Err(Error::INVALID_ARGUMENT);
                }
                lanes.push(queue.clone());
            }
        }
        Ok(Self {
            queues: lanes,
            leases: Default::default(),
            tiles: Default::default(),
            releases: Default::default(),
        })
    }

    pub(super) fn checkpoint(
        &self,
        renderer: &mut impl Renderer,
        marker: Option<BlitCompletion>,
    ) -> Result<Option<BlitCompletion>> {
        self.flush(marker);
        if self.queues.iter().any(CommandQueue::has_pending_work) {
            self.queues[0].device().submit(renderer)?;
        }
        Ok(CommandQueue::interop_checkpoint(&self.queues)?)
    }

    pub(super) fn prepare(&self, renderer: &mut impl Renderer) -> Result<()> {
        for queue in &self.queues {
            if queue.has_pending_work() {
                queue.prepare_present(renderer)?;
            }
        }
        Ok(())
    }
}

pub(super) fn select_level(underlying: Option<u32>, requested: Option<&[u32]>) -> Result<u32> {
    let Some(levels) = requested else {
        return underlying.ok_or(Error::UNSUPPORTED);
    };
    if levels.is_empty() {
        return Err(Error::INVALID_ARGUMENT);
    }
    for &level in levels {
        FeatureLevel::try_from(level)?;
    }
    levels
        .iter()
        .copied()
        .find(|level| Some(*level) <= underlying)
        .ok_or(Error::UNSUPPORTED)
}

impl Device {
    /// Bind the explicit supported subset, without advertising a hardware feature level.
    pub fn bind_on12(
        device: &d3d12::Device,
        renderer: &impl Renderer,
        queues: &[CommandQueue],
        node_mask: u32,
    ) -> Result<Self> {
        let bridge = Bridge::new(device, renderer, queues, node_mask)?;
        let mut wrapper = Self::new_for_process(
            device.dxgi_device().adapter().clone(),
            renderer,
            device.process(),
        )?;
        Rc::get_mut(&mut wrapper.2).unwrap().on12 = Some(bridge);
        Ok(wrapper)
    }

    fn bridge(&self) -> Result<&Bridge> {
        self.dxgi_device().check_live()?;
        self.2.on12.as_ref().ok_or(Error::INVALID_CALL)
    }

    pub fn d3d12_device(&self) -> Result<&d3d12::Device> {
        Ok(self.bridge()?.queues[0].device())
    }

    pub fn direct_queues(&self) -> Result<&[CommandQueue]> {
        Ok(&self.bridge()?.queues)
    }
}

#[cfg(test)]
mod tests;

const TILED: u32 = 0x40000;
const SHARED_KEYED_MUTEX: u32 = 0x100;

/// Native D3D11_RESOURCE_FLAGS, independent of the D3D12 state masks.
#[derive(Clone, Copy, Default)]
pub struct ResourceFlags {
    pub bind: u32,
    pub misc: u32,
    pub cpu_access: u32,
    pub stride: u32,
}

impl ResourceFlags {
    // D3D11_RESOURCE_FLAGS::BindFlags overrides the complete inferred mask.
    // Vertex, index, constant and stream output binds must be explicit.
    fn bindings(self, native: u32, explicit_only: u32) -> Result<u32> {
        let mut inferred = 0;
        for (available, bind) in [
            (native & 8 == 0, TextureBind::SHADER_RESOURCE),
            (native & 1 != 0, TextureBind::RENDER_TARGET),
            (native & 2 != 0, TextureBind::DEPTH_STENCIL),
            (native & 4 != 0, TextureBind::UNORDERED_ACCESS),
        ] {
            if available {
                inferred |= bind.0;
            }
        }
        if self.bind & !(inferred | explicit_only) != 0 {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(if self.bind == 0 { inferred } else { self.bind })
    }
}

/// Aliases retain one guard. The device keeps weak links for null-array release
/// and strong links only for transitions waiting for Flush.
pub(super) struct Wrapped {
    leases: Weak<Leases>,
    tiles: Rc<WrappedTiles>,
    key: Key,
    domain: u64,
    resource: Resource,
    queue: CommandQueue,
    input: ResourceState,
    output: ResourceState,
    stream_cursor: OnceCell<BufferMemory>,
    active: Cell<bool>,
    queued: Cell<bool>,
    explicit: bool,
    pub(super) keyed: Option<Rc<crate::dxgi::KeyedState>>,
}

impl Drop for Wrapped {
    fn drop(&mut self) {
        if self.resource.is_acquired_by(self.domain) {
            self.resource.cancel_checkout();
            self.resource.release(self.domain, self.output);
        }
        if let Some(leases) = self.leases.upgrade() {
            leases.borrow_mut().remove(&self.key);
        }
    }
}

impl Wrapped {
    // Alias wrappers append to the same logical stream, independent
    // of other buffers placed on the same heap.
    pub(super) fn stream_cursor(&self) -> BufferMemory {
        self.stream_cursor
            .get_or_init(|| BufferMemory::new(super::stream_output::cursor_contents(0)))
            .clone()
    }

    pub(super) fn accessible(&self) -> bool {
        self.active.get()
            && self.resource.accessible()
            && !self.queue.has_pending_work()
            && self.tiles.track(&self.resource).is_ok()
    }

    fn validate(&self) -> Result<()> {
        self.resource
            .validate_acquire(self.domain, self.input, self.output)?;
        Ok(())
    }

    pub(super) fn acquire(&self) {
        if self.keyed.is_none() {
            self.claim();
        }
    }

    pub(super) fn acquire_sync(&self) -> Result<()> {
        self.validate()?;
        self.claim();
        Ok(())
    }

    pub(super) fn validate_release(&self) -> Result<()> {
        if !self.active.get()
            || matches!(&self.resource, Resource::Texture(texture)
                if texture.interop_images().any(|image| image.overlay_readers() != Some(0)))
        {
            return Err(Error::INVALID_CALL);
        }
        self.resource.validate_release(self.domain, self.output)?;
        Ok(())
    }

    pub(super) fn release_sync(&self) {
        self.active.set(false);
        self.resource.release(self.domain, self.output);
    }

    fn claim(&self) {
        if !self.active.replace(true) {
            self.resource.acquire(self.domain, self.input);
        }
    }
}

impl Bridge {
    fn lease(
        &self,
        resource: Resource,
        input: ResourceState,
        output: ResourceState,
        explicit: bool,
        keyed: Option<Rc<crate::dxgi::KeyedState>>,
    ) -> Result<Rc<Wrapped>> {
        let primary = &self.queues[0];
        if !primary
            .device()
            .dxgi_device()
            .same_device(resource.device())
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let (key, queue) = match &resource {
            Resource::Buffer(buffer) => (Key::Buffer(buffer.interop_memory()?.id()), primary),
            Resource::Texture(texture) => {
                let queue = texture.direct_queue().unwrap_or(primary);
                if !self.queues.iter().any(|q| q.same_object(queue)) {
                    return Err(Error::INVALID_ARGUMENT);
                }
                (Key::Image(texture.interop_image().id()), queue)
            }
        };
        let key = resource.placed_identity().map_or(key, Key::Placed);
        let previous = self.leases.borrow().get(&key).and_then(Weak::upgrade);
        if let Some(lease) = previous {
            // A stand-alone subresource may share the first image of a
            // larger resource. Its ownership range is different.
            if let (Resource::Texture(a), Resource::Texture(b)) = (&resource, &lease.resource)
                && a.layout() != b.layout()
            {
                return Err(Error::INVALID_ARGUMENT);
            }
            if !lease.explicit
                || lease.input != input
                || lease.output != output
                || lease.keyed.is_some() != keyed.is_some()
            {
                return Err(Error::INVALID_ARGUMENT);
            }
            if keyed.is_none() {
                lease.validate()?;
            } else {
                resource.validate_states(input, output)?;
            }
            return Ok(lease);
        }
        let domain = crate::graphics::next_object_id().ok_or(Error::OUT_OF_MEMORY)?;
        if keyed.is_some() {
            // Keyed aliases can be constructed while another context owns
            // this resource. Only a successful AcquireSync claims the state.
            resource.validate_states(input, output)?;
        } else {
            resource.validate_acquire(domain, input, output)?;
        }
        let mut leases = self.leases.borrow_mut();
        leases.try_reserve(1).map_err(|_| Error::OUT_OF_MEMORY)?;
        let lease = Rc::new(Wrapped {
            leases: Rc::downgrade(&self.leases),
            tiles: self.tiles.clone(),
            key,
            domain,
            queue: queue.clone(),
            resource,
            input,
            output,
            stream_cursor: Default::default(),
            active: Cell::new(false),
            queued: Cell::new(false),
            explicit,
            keyed,
        });
        leases.insert(key, Rc::downgrade(&lease));
        Ok(lease)
    }

    pub(super) fn flush(&self, marker: Option<BlitCompletion>) {
        self.tiles.submit(self.queues[0].device(), marker.as_ref());
        if let Some(marker) = marker {
            for queue in &self.queues {
                queue.track_present(&marker);
            }
        }
        for lease in self.releases.borrow_mut().drain(..) {
            lease.queued.set(false);
            if !lease.active.get() {
                lease.resource.release(lease.domain, lease.output);
            }
        }
    }
}

impl Device {
    pub fn create_wrapped_volume(
        &self,
        texture: &d3d12::Texture,
        flags: ResourceFlags,
        input: ResourceState,
        output: ResourceState,
    ) -> Result<Texture3D> {
        let (volume, lease) = self.prepare_wrapped_volume(texture, flags, input, output)?;
        lease.acquire();
        Ok(volume)
    }

    pub(super) fn prepare_wrapped_volume(
        &self,
        texture: &d3d12::Texture,
        flags: ResourceFlags,
        input: ResourceState,
        output: ResourceState,
    ) -> Result<(Texture3D, Rc<Wrapped>)> {
        if texture.layout().dimension != 4 {
            return Err(Error::INVALID_ARGUMENT);
        }
        let (projection, lease) = self.prepare_texture_lease(texture, flags, input, output)?;
        let TextureStorage::Owned(allocation) = projection.storage else {
            unreachable!()
        };
        Ok((Texture3D(self.clone(), allocation), lease))
    }

    pub fn create_wrapped_texture(
        &self,
        texture: &d3d12::Texture,
        flags: ResourceFlags,
        input: ResourceState,
        output: ResourceState,
    ) -> Result<Texture2D> {
        let (wrapper, lease) = self.prepare_wrapped_texture(texture, flags, input, output)?;
        lease.acquire();
        Ok(wrapper)
    }

    pub(super) fn prepare_wrapped_texture(
        &self,
        texture: &d3d12::Texture,
        flags: ResourceFlags,
        input: ResourceState,
        output: ResourceState,
    ) -> Result<(Texture2D, Rc<Wrapped>)> {
        if !matches!(texture.layout().dimension, 2 | 3) {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.prepare_texture_lease(texture, flags, input, output)
    }

    fn prepare_texture_lease(
        &self,
        texture: &d3d12::Texture,
        flags: ResourceFlags,
        input: ResourceState,
        output: ResourceState,
    ) -> Result<(Texture2D, Rc<Wrapped>)> {
        let bridge = self.bridge()?;
        let tiled = texture.interop_image().tiled_resource().is_some();
        let allowed = GENERATE_MIPS
            | TEXTURE_CUBE
            | if tiled {
                TILED
            } else {
                RESOURCE_CLAMP | SHARED_KEYED_MUTEX
            };
        if flags.cpu_access != 0
            || flags.misc & !allowed != 0
            || flags.misc & GENERATE_MIPS != 0 && flags.misc & RESOURCE_CLAMP != 0
            || flags.stride != 0
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        if tiled {
            self.validate_tiled_texture(texture.format(), texture.sample_count())?;
        }
        let bind = TextureBind(flags.bindings(texture.flags(), 0)?);
        let layout = texture.layout();
        if tiled && layout.dimension == 4 {
            self.require_tiled_resources(3)?;
        }
        let keyed = flags.misc & SHARED_KEYED_MUTEX != 0;
        if keyed
            && (layout.dimension != 3
                || texture.sample_count() != 1
                || texture.direct_queue().is_some()
                || texture.format().attachment_depth()
                || flags.misc & (RESOURCE_CLAMP | TEXTURE_CUBE) != 0
                || !super::sharing::shareable_dxgi_format(texture.dxgi_format())
                || !self.supports_extended_resource_sharing()
                    && (layout.layers != 1 || layout.mips != 1 || flags.misc & GENERATE_MIPS != 0))
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let mutex = texture.keyed_state(keyed)?;
        if let Some(state) = &mutex {
            self.context_state().track_keyed(state)?;
        }
        let lease = bridge.lease(
            Resource::Texture(texture.clone()),
            input,
            output,
            true,
            mutex,
        )?;
        let [width, height] = texture.extent();
        let desc = Texture2DDesc {
            width,
            height,
            mip_levels: layout.mips,
            format: texture.format(),
            bind,
            usage: TextureUsage::Default,
        };
        let wrapper = self.wrap_texture(desc, texture, flags.misc, lease.clone())?;
        Ok((wrapper, lease))
    }

    pub fn create_wrapped_buffer(
        &self,
        buffer: &d3d12::Buffer,
        flags: ResourceFlags,
        input: ResourceState,
        output: ResourceState,
    ) -> Result<Buffer> {
        let (wrapper, lease) = self.prepare_wrapped_buffer(buffer, flags, input, output)?;
        lease.acquire();
        Ok(wrapper)
    }

    pub(super) fn prepare_wrapped_buffer(
        &self,
        buffer: &d3d12::Buffer,
        flags: ResourceFlags,
        input: ResourceState,
        output: ResourceState,
    ) -> Result<(Buffer, Rc<Wrapped>)> {
        const INDIRECT: u32 = 0x10;
        const RAW: u32 = 0x20;
        const STRUCTURED: u32 = 0x40;
        let bridge = self.bridge()?;
        let tiled = buffer.interop_memory()?.tiled_resource().is_some();
        let indirect = flags.misc & INDIRECT != 0;
        let bind = BufferBind(
            flags.bindings(
                buffer.flags(),
                (BufferBind::VERTEX
                    | BufferBind::INDEX
                    | BufferBind::CONSTANT
                    | BufferBind::STREAM_OUTPUT)
                    .0,
            )?,
        );
        if flags.cpu_access != 0
            || flags.misc & !(INDIRECT | RAW | STRUCTURED | if tiled { TILED } else { 0 }) != 0
            || indirect && (!buffer.size().is_multiple_of(4) || bind.contains(BufferBind::CONSTANT))
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let layout = match (flags.misc & (RAW | STRUCTURED), flags.stride) {
            (0, 0) => None,
            (RAW, 0) => Some(BufferLayout::Raw),
            (STRUCTURED, stride) => Some(BufferLayout::Structured { stride }),
            _ => return Err(Error::INVALID_ARGUMENT),
        };
        let lease = bridge.lease(Resource::Buffer(buffer.clone()), input, output, true, None)?;
        let desc = BufferDesc {
            byte_width: buffer.size(),
            bind,
            usage: BufferUsage::Default,
        };
        let wrapper = self.wrap_buffer(
            desc,
            layout,
            indirect,
            buffer.interop_range()?,
            lease.clone(),
        )?;
        Ok((wrapper, lease))
    }
}

impl Device {
    fn wrapper<'a>(&self, resource: &'a TextureResource) -> Result<&'a Rc<Wrapped>> {
        let lease = match resource {
            TextureResource::Buffer(buffer) if buffer.0.same_object(self) => buffer.1.on12.as_ref(),
            TextureResource::Texture3D(texture) if texture.0.same_object(self) => {
                texture.1.on12.get()
            }
            TextureResource::Texture1D(texture) | TextureResource::Texture2D(texture)
                if texture.device.same_object(self) =>
            {
                match &texture.storage {
                    TextureStorage::Owned(allocation) => allocation.on12.get(),
                    _ => None,
                }
            }
            _ => None,
        };
        lease
            .filter(|lease| lease.explicit)
            .ok_or(Error::INVALID_ARGUMENT)
    }

    fn transfer_wrappers(
        &self,
        resources: Option<&[TextureResource]>,
        acquire: bool,
    ) -> Result<()> {
        let bridge = self.bridge()?;
        let mut leases = Vec::new();
        let capacity = resources.map_or_else(|| bridge.leases.borrow().len(), <[_]>::len);
        leases
            .try_reserve_exact(capacity)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        if let Some(resources) = resources {
            let mut seen = HashSet::new();
            if resources.len() > 1 {
                seen.try_reserve(resources.len())
                    .map_err(|_| Error::OUT_OF_MEMORY)?;
            }
            for resource in resources {
                let lease = self.wrapper(resource)?;
                if lease.keyed.is_some() || resources.len() > 1 && !seen.insert(lease.key) {
                    return Err(Error::INVALID_ARGUMENT);
                }
                leases.push(lease.clone());
            }
        } else {
            leases.extend(
                bridge
                    .leases
                    .borrow()
                    .values()
                    .filter_map(Weak::upgrade)
                    .filter(|lease| lease.explicit && lease.keyed.is_none() && lease.active.get()),
            );
        }
        for lease in &leases {
            if acquire {
                lease.validate()?;
            } else {
                lease.validate_release()?;
            }
        }
        if acquire {
            if leases.len() > 1 {
                Resource::validate_aliases(leases.iter().map(|l| &l.resource))?;
            }
            for lease in leases {
                lease.acquire();
            }
        } else {
            let mut releases = bridge.releases.borrow_mut();
            releases
                .try_reserve(leases.len())
                .map_err(|_| Error::OUT_OF_MEMORY)?;
            for lease in leases {
                lease.active.set(false);
                if !lease.queued.replace(true) {
                    releases.push(lease);
                }
            }
        }
        Ok(())
    }

    pub fn acquire_wrapped_resources(&self, resources: &[TextureResource]) -> Result<()> {
        self.transfer_wrappers(Some(resources), true)
    }

    pub fn release_wrapped_resources(&self, resources: Option<&[TextureResource]>) -> Result<()> {
        self.transfer_wrappers(resources, false)
    }

    pub fn unwrap_underlying_volume(
        &self,
        volume: &Texture3D,
        queue: &CommandQueue,
    ) -> Result<d3d12::Texture> {
        self.unwrap_underlying_resource(&volume.interop_texture(), queue)
    }

    pub fn return_underlying_volume(
        &self,
        volume: &Texture3D,
        waits: &[(&d3d12::Fence, u64)],
    ) -> Result<()> {
        self.return_underlying_resource(&volume.interop_texture(), waits)
    }

    pub fn unwrap_underlying_resource(
        &self,
        texture: &Texture2D,
        queue: &CommandQueue,
    ) -> Result<d3d12::Texture> {
        self.publish_unwrap(texture, queue, Ok)
    }

    pub(super) fn publish_unwrap<T>(
        &self,
        texture: &Texture2D,
        queue: &CommandQueue,
        publish: impl FnOnce(d3d12::Texture) -> Result<T>,
    ) -> Result<T> {
        let bridge = self.bridge()?;
        let device = bridge.queues[0].device();
        if !texture.device.same_object(self)
            || !queue.device().same_object(device)
            || queue.kind() != QueueType::Direct
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let TextureStorage::Owned(allocation) = &texture.storage else {
            return Err(Error::INVALID_ARGUMENT);
        };
        if allocation.gdi_compatible
            || allocation.keyed_state().is_some()
            || allocation.shared.is_some()
            || allocation.desc.usage != TextureUsage::Default
            || allocation.default_cpu_access.is_some()
            || allocation.levels.iter().any(|image| image.is_offered())
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        // Check before allocating a first lease or publishing a guest reference.
        if allocation
            .levels
            .iter()
            .any(|image| image.overlay_readers() != Some(0))
        {
            return Err(Error::INVALID_CALL);
        }
        self.1.queue.ready()?;
        if bridge.queues.iter().any(CommandQueue::has_pending_work) {
            return Err(Error::WAS_STILL_DRAWING);
        }
        let lease = if let Some(lease) = allocation.on12.get() {
            lease
        } else {
            use crate::graphics::modern::{Sampling, TextureDimension, dxgi_format};
            let desc = allocation.desc;
            let bind = desc.bind;
            let flags = u32::from(bind.contains(TextureBind::RENDER_TARGET))
                | u32::from(bind.contains(TextureBind::DEPTH_STENCIL)) << 1
                | u32::from(bind.contains(TextureBind::UNORDERED_ACCESS)) << 2
                | u32::from(!bind.contains(TextureBind::SHADER_RESOURCE)) << 3;
            let layout = d3d12::texture::layout::Layout {
                dimension: match texture.dimension() {
                    TextureDimension::D1 | TextureDimension::D1Array => 2,
                    TextureDimension::D3 => 4,
                    _ => 3,
                },
                width: desc.width,
                height: desc.height,
                layers: texture.array_size(),
                mips: desc.mip_levels,
                format: if let Some(depth) = allocation.typeless_depth {
                    depth as u32
                } else if let Some(family) = allocation.typeless_color {
                    family.id
                } else {
                    dxgi_format(desc.format).ok_or(Error::UNSUPPORTED)?
                },
            };
            let sampling = Sampling {
                count: texture.sample_count(),
                pattern: texture.sample_pattern(),
            };
            let native =
                device.import_interop_images(layout, sampling, flags, &allocation.levels)?;
            let lease = bridge.lease(
                Resource::Texture(native),
                ResourceState::COMMON,
                ResourceState::COMMON,
                false,
                None,
            )?;
            lease.acquire();
            allocation.on12.get_or_init(|| lease)
        };
        if !lease.active.get() {
            return Err(Error::INVALID_CALL);
        }
        let Resource::Texture(native) = &lease.resource else {
            unreachable!()
        };
        lease.resource.check_access()?;
        let published = publish(native.clone())?;
        // The lease is exclusively acquired, so its queue, state and resource
        // generation cannot change while the host projects a new COM reference.
        lease.resource.checkout(queue)?;
        Ok(published)
    }

    pub fn return_underlying_resource(
        &self,
        texture: &Texture2D,
        waits: &[(&d3d12::Fence, u64)],
    ) -> Result<()> {
        self.bridge()?;
        if !texture.device.same_object(self) {
            return Err(Error::INVALID_ARGUMENT);
        }
        let TextureStorage::Owned(allocation) = &texture.storage else {
            return Err(Error::INVALID_ARGUMENT);
        };
        let lease = allocation.on12.get().ok_or(Error::INVALID_ARGUMENT)?;
        lease.resource.return_underlying(&lease.queue, waits)?;
        Ok(())
    }
}

// Volumes share the allocation and ownership guard with the other texture
// families. This internal projection only borrows the allocation identity.
impl Texture3D {
    pub(super) fn interop_texture(&self) -> Texture2D {
        Texture2D {
            device: self.0.clone(),
            storage: TextureStorage::Owned(self.1.clone()),
        }
    }
}
