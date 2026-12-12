use super::{
    Buffer, BufferUsage, Device, Error, Result, Texture2D, Texture3D, TextureStorage, TextureUsage,
    resources::BufferStorage, texture::clone_images,
};
use crate::{
    dxgi,
    graphics::{BlitCompletion, Image, Renderer, WeakImage},
};
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    rc::{Rc, Weak},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum OfferPriority {
    Low,
    Normal,
    High,
}

impl OfferPriority {
    pub fn from_raw(value: u32) -> Option<Self> {
        match value {
            1 => Some(Self::Low),
            2 => Some(Self::Normal),
            3 => Some(Self::High),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum ReclaimResult {
    Ok = 0,
    Discarded = 1,
    NotCommitted = 2,
}

#[derive(Clone)]
pub enum OfferResource {
    Buffer(Buffer),
    Texture2D(Texture2D),
    Texture3D(Texture3D),
}

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
enum Id {
    Buffer(u64),
    Image(u64),
}

// Preserve the original order for both publication and reclaim results. Avoid
// hash storage for short requests and quadratic identity scans for large ones.
fn validate_unique<T>(batch: &[(Id, Backing, T)]) -> Result<()> {
    if batch.len() <= 8 {
        for (i, (id, _, _)) in batch.iter().enumerate() {
            if batch[..i].iter().any(|(other, _, _)| other == id) {
                return Err(Error::INVALID_ARGUMENT);
            }
        }
    } else {
        let mut seen = HashSet::new();
        seen.try_reserve(batch.len())
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        if batch.iter().any(|(id, _, _)| !seen.insert(*id)) {
            return Err(Error::INVALID_ARGUMENT);
        }
    }
    Ok(())
}

enum Backing {
    Buffer(Rc<BufferStorage>),
    Images(Vec<Image>),
}
enum WeakBacking {
    Buffer(Weak<BufferStorage>),
    Images(Vec<WeakImage>),
}

impl OfferResource {
    fn backing(&self, device: &Device) -> Result<Backing> {
        let owns = |owner: Device| device.same_object(&owner);
        match self {
            // Wrapped 11On12 views cannot offer or decommit D3D12 storage.
            Self::Buffer(buffer)
                if owns(buffer.device())
                    && buffer.1.on12.is_none()
                    && buffer.desc().usage != BufferUsage::Immutable =>
            {
                Ok(Backing::Buffer(buffer.1.clone()))
            }
            Self::Texture2D(texture)
                if owns(texture.device()) && texture.desc().usage != TextureUsage::Immutable =>
            {
                let TextureStorage::Owned(allocation) = &texture.storage else {
                    return Err(Error::INVALID_ARGUMENT);
                };
                if allocation.on12.get().is_some() {
                    return Err(Error::INVALID_ARGUMENT);
                }
                if !allocation.shared_access.writable() {
                    return Err(Error(0x8007_0005));
                }
                if allocation.shared.is_some()
                    && !allocation
                        .keyed_state()
                        .is_some_and(|keyed| keyed.allows(device.context_state()))
                {
                    return Err(Error::INVALID_ARGUMENT);
                }
                Ok(Backing::Images(clone_images(&allocation.levels)?))
            }
            Self::Texture3D(texture)
                if owns(texture.device()) && texture.desc().usage != TextureUsage::Immutable =>
            {
                Ok(Backing::Images(clone_images(&texture.1.levels)?))
            }
            _ => Err(Error::INVALID_ARGUMENT),
        }
    }
}

impl Backing {
    fn id(&self) -> Id {
        match self {
            Self::Buffer(buffer) => Id::Buffer(buffer.memory.id()),
            Self::Images(images) => Id::Image(images[0].id()),
        }
    }

    fn busy(&self) -> bool {
        match self {
            Self::Buffer(buffer) => buffer.is_mapped(),
            Self::Images(images) => images.iter().any(Image::leased),
        }
    }

    fn set_offered(&self, state: bool) {
        match self {
            Self::Buffer(buffer) => buffer.memory.set_offered(state),
            Self::Images(images) => images.iter().for_each(|image| image.set_offered(state)),
        }
    }

    fn decommit(&self) {
        match self {
            Self::Buffer(buffer) => buffer.memory.set_charge(None),
            Self::Images(images) => images.iter().for_each(|image| image.set_charge(None)),
        }
    }

    fn unbind(&self, device: &Device) {
        let context = device.context_state();
        match self {
            Self::Buffer(buffer) => context.unbind_offered_buffer(buffer),
            Self::Images(images) => images
                .iter()
                .for_each(|image| context.unbind_shared_image(image)),
        }
    }

    fn downgrade(&self) -> Result<WeakBacking> {
        Ok(match self {
            Self::Buffer(buffer) => WeakBacking::Buffer(Rc::downgrade(buffer)),
            Self::Images(images) => {
                let mut weak = Vec::new();
                weak.try_reserve_exact(images.len())
                    .map_err(|_| Error::OUT_OF_MEMORY)?;
                weak.extend(images.iter().map(Image::downgrade));
                WeakBacking::Images(weak)
            }
        })
    }

    fn discard(
        &self,
        renderer: &mut impl Renderer,
    ) -> std::result::Result<u64, crate::graphics::RenderError> {
        match self {
            Self::Buffer(buffer) => {
                renderer.discard_offered_buffer(&buffer.memory, buffer.stream_cursor.as_ref())?;
                buffer.memory.reset_discarded_contents();
                if let Some(cursor) = &buffer.stream_cursor {
                    cursor.reset_discarded_contents();
                }
                Ok(u64::from(buffer.memory.size()))
            }
            Self::Images(images) => {
                renderer.discard_offered_images(images)?;
                let mut bytes = 0u64;
                for image in images {
                    image.reset_discarded_contents();
                    bytes = bytes.saturating_add(
                        u64::from(image.pitch())
                            * u64::from(image.format().rows(image.height()))
                            * u64::from(image.sample_count()),
                    );
                }
                Ok(bytes)
            }
        }
    }

    async fn restore(
        &self,
        renderer: &mut impl Renderer,
    ) -> std::result::Result<(), crate::graphics::RenderError> {
        match self {
            Self::Buffer(buffer) => {
                renderer
                    .restore_offered_buffer(&buffer.memory, buffer.stream_cursor.as_ref())
                    .await
            }
            Self::Images(images) => renderer.restore_offered_images(images).await,
        }
    }
}

impl WeakBacking {
    fn is_live(&self) -> bool {
        match self {
            Self::Buffer(buffer) => buffer.strong_count() != 0,
            Self::Images(images) => images.iter().all(WeakImage::is_live),
        }
    }

    fn upgrade(&self) -> Result<Option<Backing>> {
        Ok(match self {
            Self::Buffer(buffer) => buffer.upgrade().map(Backing::Buffer),
            Self::Images(images) => {
                let mut backing = Vec::new();
                backing
                    .try_reserve_exact(images.len())
                    .map_err(|_| Error::OUT_OF_MEMORY)?;
                for image in images {
                    let Some(image) = image.upgrade() else {
                        return Ok(None);
                    };
                    backing.push(image);
                }
                Some(Backing::Images(backing))
            }
        })
    }
}

#[derive(Default)]
pub(crate) struct Offers {
    records: RefCell<HashMap<Id, Offer>>,
    last_order: Cell<u64>,
}

struct Offer {
    backend: dxgi::Device,
    backing: WeakBacking,
    retirement: Option<BlitCompletion>,
    priority: OfferPriority,
    order: u64,
    result: ReclaimResult,
    allow_decommit: bool,
    transitioning: bool,
}

impl Offers {
    pub fn offer(
        &self,
        device: &Device,
        renderer: &mut impl Renderer,
        resources: &[OfferResource],
        priority: OfferPriority,
        allow_decommit: bool,
    ) -> Result<()> {
        device.dxgi_device().check_renderer(renderer)?;
        if resources.is_empty() {
            return Err(Error::INVALID_ARGUMENT);
        }
        let mut prepared = Vec::new();
        prepared
            .try_reserve_exact(resources.len())
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        for resource in resources {
            let backing = resource.backing(device)?;
            let weak = backing.downgrade()?;
            prepared.push((backing.id(), backing, weak));
        }
        validate_unique(&prepared)?;
        self.check_offer(&prepared)?;
        device.immediate_context().flush(renderer)?;
        let retirement = renderer
            .blit_completion()
            .map_err(|error| device.render_error(error))?;
        device.dxgi_device().check_live()?;
        self.check_offer(&prepared)?;
        let mut records = self.records.borrow_mut();
        let previous = self.last_order.get();
        let last = previous
            .checked_add(prepared.len() as u64)
            .ok_or(Error::OUT_OF_MEMORY)?;
        self.last_order.set(last);
        for (order, (id, backing, weak)) in (previous + 1..=last).zip(prepared) {
            backing.unbind(device);
            backing.set_offered(true);
            records.insert(
                id,
                Offer {
                    backend: device.dxgi_device().clone(),
                    backing: weak,
                    retirement: retirement.clone(),
                    priority,
                    order,
                    result: ReclaimResult::Ok,
                    allow_decommit,
                    transitioning: false,
                },
            );
        }
        Ok(())
    }

    fn check_offer(&self, prepared: &[(Id, Backing, WeakBacking)]) -> Result<()> {
        let mut records = self.records.borrow_mut();
        if prepared.iter().any(|(id, backing, _)| {
            backing.busy() || records.get(id).is_some_and(|offer| offer.backing.is_live())
        }) {
            return Err(Error::INVALID_ARGUMENT);
        }
        if records.capacity() - records.len() < prepared.len() {
            records.retain(|_, offer| offer.backing.is_live());
        }
        records
            .try_reserve(prepared.len())
            .map_err(|_| Error::OUT_OF_MEMORY)
    }

    pub(super) fn prepare_reclaim(
        &self,
        device: &Device,
        resources: &[OfferResource],
    ) -> Result<Reclaim<'_>> {
        device.dxgi_device().check_live()?;
        if resources.is_empty() {
            return Err(Error::INVALID_ARGUMENT);
        }
        let mut requested = Vec::new();
        requested
            .try_reserve_exact(resources.len())
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        let mut records = self.records.borrow_mut();
        for resource in resources {
            let backing = resource.backing(device)?;
            let id = backing.id();
            let offer = records
                .get(&id)
                .filter(|offer| !offer.transitioning)
                .ok_or(Error::INVALID_ARGUMENT)?;
            requested.push((id, backing, offer.result));
        }
        validate_unique(&requested)?;
        for (id, _, _) in &requested {
            records.get_mut(id).unwrap().transitioning = true;
        }
        Ok(Reclaim {
            offers: self,
            requested,
            committed: false,
        })
    }

    pub fn discard(
        &self,
        renderer: &mut impl Renderer,
        required_bytes: u64,
        adapter: Option<&dxgi::Adapter>,
    ) -> Result<u64> {
        if required_bytes == 0 {
            return Ok(0);
        }
        let mut eligible = Vec::new();
        {
            let mut records = self.records.borrow_mut();
            records.retain(|_, offer| offer.backing.is_live());
            eligible
                .try_reserve_exact(records.len())
                .map_err(|_| Error::OUT_OF_MEMORY)?;
            eligible.extend(records.iter().filter_map(|(id, offer)| {
                let matches = adapter.is_none_or(|requested| {
                    let offered = offer.backend.adapter();
                    offered.same_identity(requested)
                });
                (matches && offer.can_discard()).then_some((*id, offer.priority, offer.order))
            }));
        }
        eligible.sort_unstable_by_key(|(_, priority, order)| (*priority, *order));
        let mut bytes = 0u64;
        for (id, _, order) in eligible {
            if bytes >= required_bytes {
                break;
            }
            let (backing, backend) = {
                let mut records = self.records.borrow_mut();
                let Some(offer) = records
                    .get_mut(&id)
                    .filter(|offer| offer.order == order && offer.can_discard())
                else {
                    continue;
                };
                let Some(backing) = offer.backing.upgrade()? else {
                    continue;
                };
                offer.transitioning = true;
                (backing, offer.backend.clone())
            };
            let result = if backend.check_renderer(renderer).is_ok() {
                backing
                    .discard(renderer)
                    .map(Some)
                    .map_err(dxgi::Error::from)
            } else {
                Ok(None)
            };
            let mut records = self.records.borrow_mut();
            let offer = records.get_mut(&id).unwrap();
            offer.transitioning = false;
            if let Some(released) = result? {
                bytes = bytes.saturating_add(released);
                offer.result = if offer.allow_decommit {
                    backing.decommit();
                    ReclaimResult::NotCommitted
                } else {
                    ReclaimResult::Discarded
                };
            }
        }
        Ok(bytes)
    }
}

impl Offer {
    fn can_discard(&self) -> bool {
        self.result == ReclaimResult::Ok
            && !self.transitioning
            && self
                .retirement
                .as_ref()
                .is_none_or(BlitCompletion::is_complete)
    }
}

impl super::SharedTextures {
    pub fn offer_resources(
        &self,
        device: &Device,
        renderer: &mut impl Renderer,
        resources: &[OfferResource],
        priority: OfferPriority,
    ) -> Result<()> {
        self.offer_resources1(device, renderer, resources, priority, 0)
    }

    pub fn offer_resources1(
        &self,
        device: &Device,
        renderer: &mut impl Renderer,
        resources: &[OfferResource],
        priority: OfferPriority,
        flags: u32,
    ) -> Result<()> {
        if flags > 1 {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.offers
            .offer(device, renderer, resources, priority, flags == 1)
    }

    pub fn discard_offered_resources(
        &self,
        renderer: &mut impl Renderer,
        bytes_to_release: u64,
    ) -> Result<u64> {
        self.offers.discard(renderer, bytes_to_release, None)
    }

    pub async fn reclaim_resources(
        &self,
        device: &Device,
        renderer: &mut impl Renderer,
        resources: &[OfferResource],
    ) -> Result<Vec<bool>> {
        self.reclaim(device, renderer, resources, |value| {
            value != ReclaimResult::Ok
        })
        .await
    }

    pub async fn reclaim_resources1(
        &self,
        device: &Device,
        renderer: &mut impl Renderer,
        resources: &[OfferResource],
    ) -> Result<Vec<ReclaimResult>> {
        self.reclaim(device, renderer, resources, std::convert::identity)
            .await
    }

    async fn reclaim<T>(
        &self,
        device: &Device,
        renderer: &mut impl Renderer,
        resources: &[OfferResource],
        project: impl Fn(ReclaimResult) -> T,
    ) -> Result<Vec<T>> {
        let reclaim = self.offers.prepare_reclaim(device, resources)?;
        let mut result = Vec::new();
        result
            .try_reserve_exact(resources.len())
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        result.extend(reclaim.results().map(project));
        reclaim.restore(device, renderer).await?;
        reclaim.commit();
        Ok(result)
    }
}

pub(super) struct Reclaim<'a> {
    offers: &'a Offers,
    requested: Vec<(Id, Backing, ReclaimResult)>,
    committed: bool,
}

impl Reclaim<'_> {
    pub async fn restore(&self, device: &Device, renderer: &mut impl Renderer) -> Result<()> {
        device.dxgi_device().check_renderer(renderer)?;
        for (_, backing, result) in &self.requested {
            if *result == ReclaimResult::Discarded {
                backing
                    .restore(renderer)
                    .await
                    .map_err(|error| device.render_error(error))?;
            }
        }
        device.dxgi_device().check_live()?;
        Ok(())
    }

    pub fn results(&self) -> impl Iterator<Item = ReclaimResult> + '_ {
        self.requested.iter().map(|(_, _, result)| *result)
    }

    pub fn commit(mut self) {
        let mut records = self.offers.records.borrow_mut();
        for (id, backing, result) in &self.requested {
            records.remove(id);
            // The old identity must remain unavailable to every alias after decommit.
            if *result != ReclaimResult::NotCommitted {
                backing.set_offered(false);
            }
        }
        self.committed = true;
    }
}

impl Drop for Reclaim<'_> {
    fn drop(&mut self) {
        if !self.committed {
            let mut records = self.offers.records.borrow_mut();
            for (id, _, _) in &self.requested {
                records.get_mut(id).unwrap().transitioning = false;
            }
        }
    }
}

#[cfg(test)]
mod tests;
