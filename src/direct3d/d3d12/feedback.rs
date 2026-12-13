//! Opaque sampler-feedback resources are not sampleable textures. Each map
//! has one storage allocation, with a separate logical state for every
//! public subresource even when a MinMip layer represents the whole chain.
use super::{
    Device, Error, ResourceState, Result, Texture,
    device::Owner,
    state::{Class, Tracking, alias},
    texture::layout::Layout,
};
use crate::{
    dxgi,
    graphics::{AllocationCharge, modern::BufferMemory},
};
use std::{
    cell::RefCell,
    collections::BTreeMap,
    rc::{Rc, Weak},
};

pub(crate) const MIN_MIP: u32 = 189;
pub(crate) const REGION_USED: u32 = 190;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Description {
    pub shape: Layout,
    pub region: [u32; 3],
    pub flags: u32,
    pub alignment: u64,
    stride: u32,
}

impl Description {
    pub(crate) fn new(shape: Layout, region: [u32; 3], flags: u32, alignment: u64) -> Result<Self> {
        let shape = shape.normalized().ok_or(Error::INVALID_ARGUMENT)?;
        if shape.dimension != 3
            || !matches!(shape.format, MIN_MIP | REGION_USED)
            || !matches!(alignment, 0 | 65536)
            || flags & 4 == 0
            || flags & !(4 | 8 | 32) != 0
            || region[2] > 1
            || [shape.width, shape.height]
                .into_iter()
                .zip(region)
                .any(|(edge, span)| !span.is_power_of_two() || span < 4 || span > edge / 2)
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let mut desc = Self {
            shape,
            region,
            flags,
            alignment,
            stride: 0,
        };
        desc.stride = desc.mip_offset(desc.decoded_mips());
        desc.stride
            .checked_mul(shape.layers)
            .and_then(|v| v.checked_mul(4))
            .ok_or(Error::OUT_OF_MEMORY)?;
        Ok(desc)
    }

    pub(crate) fn min_mip(self) -> bool {
        self.shape.format == MIN_MIP
    }
    pub(crate) fn decoded_mips(self) -> u32 {
        if self.min_mip() { 1 } else { self.shape.mips }
    }
    pub(crate) fn extent(self, mip: u32) -> [u32; 2] {
        [
            (self.shape.width.div_ceil(self.region[0]) >> mip).max(1),
            (self.shape.height.div_ceil(self.region[1]) >> mip).max(1),
        ]
    }
    // MinMip packs all mip bits into one u32 per region. RegionUsed begins each mip
    // on a word boundary so a single subresource can be replaced in place.
    fn mip_offset(self, mip: u32) -> u32 {
        (0..mip)
            .map(|n| {
                let [w, h] = self.extent(n);
                if self.min_mip() {
                    w * h
                } else {
                    (w * h).div_ceil(32)
                }
            })
            .sum()
    }
    pub(super) fn word_offset(self, layer: u32, mip: u32) -> u32 {
        layer * self.stride + self.mip_offset(mip)
    }
    pub(super) fn bytes(self) -> u32 {
        self.stride * self.shape.layers * 4
    }
    pub(crate) fn allocation(self) -> (u64, u64) {
        (u64::from(self.bytes()).next_multiple_of(65536), 65536)
    }
    pub(super) fn compatible(self, other: Self) -> bool {
        self.shape == other.shape && self.region[..2] == other.region[..2]
    }
}

type Key = (u64, Layout, [u32; 2]);
type Entries = BTreeMap<Key, Weak<Backing>>;

#[derive(Default)]
pub(super) struct Placements(Rc<RefCell<Entries>>);
impl Placements {
    pub(super) fn empty(&self) -> bool {
        self.0.borrow().is_empty()
    }
    pub(super) fn get(
        &self,
        offset: u64,
        desc: Description,
        charge: &Rc<AllocationCharge>,
    ) -> Rc<Backing> {
        let key = (offset, desc.shape, [desc.region[0], desc.region[1]]);
        let mut entries = self.0.borrow_mut();
        let slot = entries.entry(key).or_default();
        slot.upgrade().unwrap_or_else(|| {
            let mut backing = Backing::new(desc, charge);
            backing.slot = Some((self.0.clone(), key));
            let backing = Rc::new(backing);
            *slot = Rc::downgrade(&backing);
            backing
        })
    }
}

pub(super) struct Backing {
    memory: BufferMemory,
    slot: Option<(Rc<RefCell<Entries>>, Key)>,
}
impl Backing {
    fn new(desc: Description, charge: &Rc<AllocationCharge>) -> Self {
        // Texture2D limits give two 16-bit dimensions and at most 15 mips.
        // Keep this metadata with the backing, including arena remaps.
        let shape = desc.shape;
        let layout = [
            shape.width | (shape.height << 16),
            desc.region[0].ilog2()
                | (desc.region[1].ilog2() << 4)
                | (shape.mips << 8)
                | (shape.layers << 12),
        ];
        let memory = BufferMemory::feedback(desc.bytes(), layout);
        memory.set_shared_charge(charge);
        Self { memory, slot: None }
    }
}
impl Drop for Backing {
    fn drop(&mut self) {
        if let Some((entries, key)) = &self.slot {
            entries.borrow_mut().remove(key);
        }
    }
}

pub(super) struct Storage {
    device: Owner,
    desc: Description,
    backing: Rc<Backing>,
    states: Box<[Tracking]>,
    heap_flags: u32,
}

#[derive(Clone)]
pub(crate) struct Map(pub(super) Rc<Storage>);

impl Device {
    pub(crate) fn create_feedback(
        &self,
        desc: Description,
        heap_flags: u32,
        state: ResourceState,
    ) -> Result<Map> {
        self.check_live()?;
        if heap_flags & !(super::CREATE_NOT_RESIDENT | 0x1000) != 0 {
            return Err(Error::INVALID_ARGUMENT);
        }
        let charge = self.heap_charge(u64::from(desc.bytes()), heap_flags)?;
        let backing = Rc::new(Backing::new(desc, &charge));
        self.feedback(desc, state, heap_flags, backing, charge, None)
    }
    pub(super) fn feedback(
        &self,
        desc: Description,
        state: ResourceState,
        heap_flags: u32,
        backing: Rc<Backing>,
        charge: Rc<AllocationCharge>,
        placement: Option<Rc<alias::Placement>>,
    ) -> Result<Map> {
        self.check_live()?;
        let limits = self.limits();
        let shape = desc.shape;
        if shape.width.max(shape.height) > limits.texture_2d
            || shape.layers > limits.texture_array_layers
            || u64::from(desc.bytes()) > limits.buffer_bytes
        {
            return Err(Error::UNSUPPORTED);
        }
        let mut states = Vec::new();
        states
            .try_reserve_exact(shape.count() as usize)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        for _ in 0..shape.count() {
            let mut tracking = Tracking::new(Class::Feedback { flags: desc.flags }, state)?;
            tracking.charge = Some(charge.clone());
            tracking.placement = placement.clone();
            states.push(tracking);
        }
        Ok(Map(Rc::new(Storage {
            device: self.owner(),
            desc,
            backing,
            states: states.into(),
            heap_flags,
        })))
    }
}

impl Map {
    pub(crate) fn description(&self) -> Description {
        self.0.desc
    }
    pub(crate) fn device(&self) -> &dxgi::Device {
        &self.0.device
    }
    pub(crate) fn heap_flags(&self) -> u32 {
        self.0.heap_flags
    }
    pub(crate) fn weak_native(&self) -> Weak<dyn std::any::Any> {
        Rc::<Storage>::downgrade(&self.0)
    }
    pub(crate) fn residency(&self) -> Result<&Rc<AllocationCharge>> {
        let state = &self.0.states[0];
        if state.placement.is_some() {
            return Err(Error::INVALID_ARGUMENT);
        }
        state.charge.as_ref().ok_or(Error::INVALID_ARGUMENT)
    }
    pub(super) fn memory(&self) -> &BufferMemory {
        &self.0.backing.memory
    }
    pub(super) fn states(&self) -> &[Tracking] {
        &self.0.states
    }
    pub(super) fn validate_pair(&self, texture: &Texture) -> Result<()> {
        let shape = texture.layout();
        if !self.device().same_device(texture.dxgi_device())
            || texture.flags() & 8 != 0
            || texture.sample_count() != 1
            || (Layout {
                format: self.0.desc.shape.format,
                ..shape
            }) != self.0.desc.shape
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn layout() -> Layout {
        Layout {
            dimension: 3,
            width: 15,
            height: 15,
            mips: 4,
            layers: 2,
            format: MIN_MIP,
        }
    }

    #[test]
    fn min_mip_is_flat_and_region_masks_use_independent_word_slices() {
        let min = Description::new(layout(), [4, 4, 0], 4, 0).unwrap();
        assert_eq!(min.extent(0), [4, 4]);
        assert_eq!(min.bytes(), 2 * 16 * 4);
        assert_eq!(min.word_offset(1, 0), 16);
        let used = Description::new(
            Layout {
                format: REGION_USED,
                ..layout()
            },
            [4, 4, 1],
            4,
            0,
        )
        .unwrap();
        assert_eq!(used.extent(1), [2, 2]);
        assert_eq!(used.extent(3), [1, 1]);
        assert_eq!(used.word_offset(1, 3), 7);
        assert_eq!(used.bytes(), 2 * 4 * 4);
        for invalid in [[6, 4, 1], [2, 4, 0], [4, 8, 0], [4, 4, 2]] {
            assert_eq!(
                Description::new(layout(), invalid, 4, 0),
                Err(Error::INVALID_ARGUMENT)
            );
        }
        for flags in [0, 5, 6, 0x44] {
            assert_eq!(
                Description::new(layout(), [4, 4, 1], flags, 0),
                Err(Error::INVALID_ARGUMENT)
            );
        }
    }

    #[test]
    fn identical_placements_share_storage_but_states_and_alias_checks_stay_distinct() {
        use super::super::{Devices, TextureHeap, state::GroupStates};
        use crate::graphics::{Clear, Draw, RenderError, Renderer};
        struct Gpu;
        impl Renderer for Gpu {
            fn draw(&mut self, _: Draw<'_>) -> std::result::Result<(), RenderError> {
                unreachable!()
            }
            fn clear(&mut self, _: Clear<'_>) -> std::result::Result<(), RenderError> {
                unreachable!()
            }
        }
        let adapter = dxgi::Factory::new(vec![dxgi::AdapterDesc::new(1)])
            .unwrap()
            .enum_adapter(0)
            .unwrap();
        let device = Devices::default().create(1, adapter, &Gpu).unwrap();
        let desc = Description::new(layout(), [4, 4, 1], 4, 0).unwrap();
        let heap = TextureHeap::new(&device, 65536, 65536, 0x44).unwrap();
        let a = heap
            .place_feedback(&device, 0, desc, ResourceState::UNORDERED_ACCESS)
            .unwrap();
        let b = heap
            .place_feedback(&device, 0, desc, ResourceState::COPY_SOURCE)
            .unwrap();
        assert_eq!(a.memory().id(), b.memory().id());
        assert_eq!(
            a.memory().feedback_layout(),
            Some([15 | (15 << 16), 0x2422])
        );
        let mut states = GroupStates::default();
        states
            .access(&a.states()[0], ResourceState::UNORDERED_ACCESS)
            .unwrap();
        assert!(
            states
                .access(&b.states()[0], ResourceState::COPY_SOURCE)
                .is_err()
        );
        assert!(heap.tile_pool(&device).is_err());
        assert!(b.residency().is_err());
        drop(heap);
        assert_eq!(b.states()[0].state(), ResourceState::COPY_SOURCE);
    }
}
