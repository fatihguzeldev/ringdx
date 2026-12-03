use super::{
    Buffer, BufferUsage, Device, Error, Result, Texture2D, Texture3D, TextureStorage, TextureUsage,
    resources::BufferStorage,
};
use crate::{
    dxgi,
    graphics::{BlitCompletion, Image, Renderer, WeakImage},
};
use std::{
    cell::RefCell,
    collections::HashMap,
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
            Self::Buffer(buffer)
                if owns(buffer.device()) && buffer.desc().usage != BufferUsage::Immutable =>
            {
                Ok(Backing::Buffer(buffer.1.clone()))
            }
            Self::Texture2D(texture)
                if owns(texture.device()) && texture.desc().usage != TextureUsage::Immutable =>
            {
                let TextureStorage::Owned(allocation) = &texture.storage else {
                    return Err(Error::INVALID_ARGUMENT);
                };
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

fn clone_images(images: &[Image]) -> Result<Vec<Image>> {
    let mut result = Vec::new();
    result
        .try_reserve_exact(images.len())
        .map_err(|_| Error::OUT_OF_MEMORY)?;
    result.extend_from_slice(images);
    Ok(result)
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
    fn upgrade(&self) -> Option<Backing> {
        match self {
            Self::Buffer(buffer) => buffer.upgrade().map(Backing::Buffer),
            Self::Images(images) => images
                .iter()
                .map(WeakImage::upgrade)
                .collect::<Option<Vec<_>>>()
                .map(Backing::Images),
        }
    }
}

#[derive(Default)]
pub(crate) struct Offers(RefCell<HashMap<Id, Offer>>);

struct Offer {
    backend: dxgi::Device,
    backing: WeakBacking,
    retirement: Option<BlitCompletion>,
    priority: OfferPriority,
    order: u64,
    discarded: bool,
    reclaiming: bool,
}

impl Offers {
    pub fn offer(
        &self,
        device: &Device,
        renderer: &mut impl Renderer,
        resources: &[OfferResource],
        priority: OfferPriority,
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
            if backing.busy() || prepared.iter().any(|(id, _, _)| *id == backing.id()) {
                return Err(Error::INVALID_ARGUMENT);
            }
            let weak = backing.downgrade()?;
            prepared.push((backing.id(), backing, weak));
        }
        self.0
            .borrow_mut()
            .try_reserve(prepared.len())
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        device.immediate_context().flush(renderer)?;
        let retirement = renderer
            .blit_completion()
            .map_err(|error| device.render_error(error))?;
        device.dxgi_device().check_live()?;
        let mut records = self.0.borrow_mut();
        if prepared.iter().any(|(id, _, _)| {
            records
                .get(id)
                .is_some_and(|offer| offer.backing.upgrade().is_some())
        }) {
            return Err(Error::INVALID_ARGUMENT);
        }
        let mut order = records
            .values()
            .map(|offer| offer.order)
            .max()
            .unwrap_or_default();
        order
            .checked_add(prepared.len() as u64)
            .ok_or(Error::OUT_OF_MEMORY)?;
        for (id, backing, weak) in prepared {
            order += 1;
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
                    discarded: false,
                    reclaiming: false,
                },
            );
        }
        Ok(())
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
        let mut records = self.0.borrow_mut();
        for resource in resources {
            let backing = resource.backing(device)?;
            let id = backing.id();
            let offer = records
                .get(&id)
                .filter(|offer| !offer.reclaiming)
                .ok_or(Error::INVALID_ARGUMENT)?;
            if requested.iter().any(|(prior, _, _)| *prior == id) {
                return Err(Error::INVALID_ARGUMENT);
            }
            requested.push((id, backing, offer.discarded));
        }
        for (id, _, _) in &requested {
            records.get_mut(id).unwrap().reclaiming = true;
        }
        Ok(Reclaim {
            offers: self,
            requested,
            committed: false,
        })
    }

    pub fn discard(&self, renderer: &mut impl Renderer, required_bytes: u64) -> Result<u64> {
        let mut records = self.0.borrow_mut();
        records.retain(|_, offer| offer.backing.upgrade().is_some());
        let mut eligible = Vec::new();
        eligible
            .try_reserve_exact(records.len())
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        eligible.extend(records.iter_mut().filter(|(_, offer)| {
            !offer.discarded
                && !offer.reclaiming
                && offer
                    .retirement
                    .as_ref()
                    .is_none_or(BlitCompletion::is_complete)
                && offer.backend.check_renderer(renderer).is_ok()
        }));
        eligible.sort_unstable_by_key(|(_, offer)| (offer.priority, offer.order));
        let mut bytes = 0u64;
        for (_, offer) in eligible {
            if bytes >= required_bytes {
                break;
            }
            if let Some(backing) = offer.backing.upgrade() {
                bytes = bytes.saturating_add(backing.discard(renderer).map_err(dxgi::Error::from)?);
                offer.discarded = true;
            }
        }
        Ok(bytes)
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
        self.offers.offer(device, renderer, resources, priority)
    }

    pub fn discard_offered_resources(
        &self,
        renderer: &mut impl Renderer,
        bytes_to_release: u64,
    ) -> Result<u64> {
        self.offers.discard(renderer, bytes_to_release)
    }

    pub async fn reclaim_resources(
        &self,
        device: &Device,
        renderer: &mut impl Renderer,
        resources: &[OfferResource],
    ) -> Result<Vec<bool>> {
        let reclaim = self.offers.prepare_reclaim(device, resources)?;
        let mut result = Vec::new();
        result
            .try_reserve_exact(resources.len())
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        result.extend(reclaim.discarded());
        reclaim.restore(device, renderer).await?;
        reclaim.commit();
        Ok(result)
    }
}

pub(super) struct Reclaim<'a> {
    offers: &'a Offers,
    requested: Vec<(Id, Backing, bool)>,
    committed: bool,
}

impl Reclaim<'_> {
    pub async fn restore(&self, device: &Device, renderer: &mut impl Renderer) -> Result<()> {
        device.dxgi_device().check_renderer(renderer)?;
        for (_, backing, discarded) in &self.requested {
            if *discarded {
                backing
                    .restore(renderer)
                    .await
                    .map_err(|error| device.render_error(error))?;
            }
        }
        device.dxgi_device().check_live()?;
        Ok(())
    }

    pub fn discarded(&self) -> impl Iterator<Item = bool> + '_ {
        self.requested.iter().map(|(_, _, discarded)| *discarded)
    }

    pub fn commit(mut self) {
        let mut records = self.offers.0.borrow_mut();
        for (id, backing, _) in &self.requested {
            records.remove(id);
            backing.set_offered(false);
        }
        self.committed = true;
    }
}

impl Drop for Reclaim<'_> {
    fn drop(&mut self) {
        if !self.committed {
            let mut records = self.offers.0.borrow_mut();
            for (id, _, _) in &self.requested {
                records.get_mut(id).unwrap().reclaiming = false;
            }
        }
    }
}

#[cfg(test)]
mod tests;
