pub(super) mod alias;
mod depth;
pub(crate) mod enhanced;
use super::texture::Color;
use super::{Buffer, Error, QueueType, Result, resources::Uploads};
use crate::graphics::modern::SamplePositions;
use alias::AliasChanges;
use std::{cell::Cell, collections::BTreeMap, ops::BitOr, rc::Rc};

/// The legacy state bits are kept intact so a read transition can combine uses.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ResourceState(pub u32);

impl ResourceState {
    pub const VIDEO_PROCESS_READ: Self = Self(0x40000);
    pub const VIDEO_PROCESS_WRITE: Self = Self(0x80000);
    pub const COMMON: Self = Self(0);
    pub const PRESENT: Self = Self::COMMON;
    pub const VERTEX_AND_CONSTANT_BUFFER: Self = Self(1);
    pub const INDEX_BUFFER: Self = Self(2);
    pub const RENDER_TARGET: Self = Self(4);
    pub const UNORDERED_ACCESS: Self = Self(8);
    pub const DEPTH_WRITE: Self = Self(0x10);
    pub const DEPTH_READ: Self = Self(0x20);
    pub const STREAM_OUT: Self = Self(0x100);
    pub const RESOLVE_DEST: Self = Self(0x1000);
    pub const RESOLVE_SOURCE: Self = Self(0x2000);
    pub const NON_PIXEL_SHADER_RESOURCE: Self = Self(0x40);
    pub const PIXEL_SHADER_RESOURCE: Self = Self(0x80);
    pub const INDIRECT_ARGUMENT: Self = Self(0x200);
    pub const COPY_DEST: Self = Self(0x400);
    pub const COPY_SOURCE: Self = Self(0x800);
    pub const GENERIC_READ: Self = Self(0xac3);

    fn includes(self, required: Self) -> bool {
        self.0 & required.0 == required.0
    }

    fn read_only(self) -> bool {
        self != Self::COMMON && Self::GENERIC_READ.includes(self)
    }

    pub(super) fn valid_on(self, kind: QueueType) -> bool {
        if matches!(self, Self::VIDEO_PROCESS_READ | Self::VIDEO_PROCESS_WRITE) {
            return kind == QueueType::VideoProcess;
        }
        match kind {
            QueueType::VideoProcess => self == Self::COMMON,
            QueueType::Direct => true,
            QueueType::Compute => {
                self.0
                    & (Self::INDEX_BUFFER
                        | Self::RENDER_TARGET
                        | Self::PIXEL_SHADER_RESOURCE
                        | Self::DEPTH_WRITE
                        | Self::DEPTH_READ
                        | Self::STREAM_OUT
                        | Self::RESOLVE_DEST
                        | Self::RESOLVE_SOURCE)
                        .0
                    == 0
            }
            QueueType::Copy => matches!(self, Self::COMMON | Self::COPY_SOURCE | Self::COPY_DEST),
            QueueType::Bundle => false,
        }
    }
}

impl BitOr for ResourceState {
    type Output = Self;

    fn bitor(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transition {
    Full,
    Begin,
    End,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Class {
    Buffer { flags: u32 },
    Upload,
    Readback,
    Texture { flags: u32 },
    Feedback { flags: u32 },
}

impl Class {
    pub(super) fn allows(self, state: ResourceState) -> bool {
        use ResourceState as S;
        match self {
            Self::Buffer { flags } => match state {
                S::RESOLVE_SOURCE | S::RESOLVE_DEST => true,
                S::RENDER_TARGET => flags & 1 != 0,
                S::UNORDERED_ACCESS => flags & 4 != 0,
                _ => state.read_only() || matches!(state, S::COMMON | S::COPY_DEST | S::STREAM_OUT),
            },
            Self::Feedback { .. } => {
                matches!(
                    state,
                    S::COMMON | S::UNORDERED_ACCESS | S::RESOLVE_DEST | S::COPY_DEST
                ) || (S::RESOLVE_SOURCE | S::COPY_SOURCE).includes(state)
            }
            Self::Upload => state == S::GENERIC_READ,
            Self::Readback => state == S::COPY_DEST,
            Self::Texture { flags } => {
                let depth = flags & 2 != 0;
                match state {
                    S::COPY_DEST => true,
                    S::RENDER_TARGET => flags & 1 != 0,
                    S::UNORDERED_ACCESS => flags & 4 != 0,
                    S::DEPTH_WRITE => depth,
                    S::VIDEO_PROCESS_READ | S::VIDEO_PROCESS_WRITE => !depth,
                    // DECOMPRESS permits equal sample counts, including 1×.
                    S::RESOLVE_DEST => true,
                    _ => {
                        let mut reads = S::COPY_SOURCE | S::RESOLVE_SOURCE;
                        if flags & 8 == 0 {
                            reads = reads | S::PIXEL_SHADER_RESOURCE | S::NON_PIXEL_SHADER_RESOURCE;
                        }
                        if depth {
                            reads = reads | S::DEPTH_READ;
                        }
                        reads.includes(state)
                    }
                }
            }
        }
    }

    fn promotes(self, state: ResourceState) -> bool {
        use ResourceState as S;
        self.allows(state)
            && match self {
                Self::Buffer { .. } => true,
                Self::Feedback { flags } => {
                    flags & 32 != 0 || matches!(state, S::COPY_DEST | S::COPY_SOURCE)
                }
                // Depth/stencil images never promote from COMMON.
                Self::Texture { flags, .. } if flags & 2 == 0 => {
                    flags & 32 != 0
                        || state == S::COPY_DEST
                        || (S::COPY_SOURCE
                            | S::PIXEL_SHADER_RESOURCE
                            | S::NON_PIXEL_SHADER_RESOURCE)
                            .includes(state)
                }
                _ => false,
            }
    }
}

#[derive(Clone, Copy, Default)]
pub(super) struct Ownership {
    pub acquired: Option<u64>,
    pub checkout: Option<u64>,
}

impl Ownership {
    pub(super) fn exclusive(self) -> bool {
        self.acquired.is_some() && self.checkout.is_none()
    }
}

#[derive(Clone, Copy, Default)]
struct Usage {
    ownership: Ownership,
    state: ResourceState,
    // None uses legacy promotion. Some(COMMON) stays in enhanced mode.
    layout: Option<u32>,
    target: Option<(enhanced::Split, u64)>,
    promoted: bool,
}

/// DXGI keeps this state with each fixed physical index, even with no public view alive.
#[derive(Clone, Default)]
pub(crate) struct BackBufferState(Rc<Cell<Usage>>);

impl BackBufferState {
    pub(crate) fn is_presentable(&self) -> bool {
        let usage = self.0.get();
        usage.state == ResourceState::PRESENT
            && usage.layout.unwrap_or_default() == 0
            && usage.target.is_none()
            && usage.ownership.checkout.is_none()
            && !usage.ownership.exclusive()
    }
}

#[derive(Clone)]
pub(super) struct Tracking {
    class: Class,
    pub(super) placement: Option<Rc<alias::Placement>>,
    pub(super) charge: Option<Rc<crate::graphics::AllocationCharge>>,
    pub(super) tiles: Option<crate::graphics::tiled::TileMemory>,
    usage: Rc<Cell<Usage>>,
}

impl Tracking {
    pub(super) fn new(class: Class, state: ResourceState) -> Result<Self> {
        if !class.allows(state) {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(Self {
            class,
            placement: None,
            tiles: None,
            charge: None,
            usage: Rc::new(Cell::new(Usage {
                state,
                ..Default::default()
            })),
        })
    }

    // A second plane starts in the same state and shares allocation lifetime,
    // but its barriers, implicit transitions and split state are independent.
    pub(super) fn sibling_plane(&self) -> Self {
        Self {
            usage: Rc::new(Cell::new(self.usage.get())),
            ..self.clone()
        }
    }

    pub(super) fn back_buffer(state: &BackBufferState, shader_input: bool) -> Self {
        Self {
            class: Class::Texture {
                flags: if shader_input { 1 } else { 9 },
            },
            usage: state.0.clone(),
            placement: None,
            tiles: None,
            charge: None,
        }
    }

    pub(super) fn subresource_key(&self) -> *const () {
        Rc::as_ptr(&self.usage).cast()
    }

    pub(super) fn same_subresource(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.usage, &other.usage)
    }

    pub(super) fn share_usage(&mut self, other: &Self) {
        self.usage = other.usage.clone();
    }

    pub(super) fn check_resident(&self) -> Result<()> {
        if self.charge.as_ref().is_some_and(|c| !c.resident()) {
            return Err(Error::INVALID_CALL);
        }
        Ok(())
    }

    pub(super) fn state(&self) -> ResourceState {
        self.usage.get().state
    }

    pub(super) fn allows(&self, state: ResourceState) -> bool {
        self.class.allows(state)
    }

    pub(super) fn resource_flags(&self) -> u32 {
        match self.class {
            Class::Feedback { flags } | Class::Texture { flags, .. } | Class::Buffer { flags } => {
                flags
            }
            Class::Upload | Class::Readback => 0,
        }
    }

    pub(super) fn ownership(&self) -> Ownership {
        self.usage.get().ownership
    }

    pub(super) fn can_transfer(&self, state: ResourceState) -> bool {
        self.usage.get().target.is_none()
            && self.usage.get().layout.unwrap_or_default() == 0
            && self.allows(state)
            && self.placement.as_ref().is_none_or(|p| p.can_acquire())
    }

    // Abandoning a checkout must not overwrite the producer's state or a split barrier.
    pub(super) fn cancel_checkout(&self) {
        let mut usage = self.usage.get();
        if usage.ownership.checkout.is_some() {
            if let Some(p) = &self.placement {
                p.hold(false);
            }
            usage.ownership = Ownership::default();
            self.usage.set(usage);
        }
    }

    // Call only after preflighting the entire operation, including every alias.
    pub(super) fn transfer(&self, ownership: Ownership, state: ResourceState) {
        debug_assert!(self.can_transfer(state));
        if let Some(p) = &self.placement {
            let held = |o: Ownership| o.acquired.is_some() || o.checkout.is_some();
            if held(ownership) != held(self.ownership()) {
                p.hold(held(ownership));
            }
        }
        self.usage.set(Usage {
            ownership,
            state,
            ..Default::default()
        });
    }
}

// New storage has no previous depth data to decompress. In particular,
// transitioning it before its first clear must not select a sample pattern.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum DepthHistory {
    #[default]
    Unwritten,
    Written(Option<SamplePositions>),
}

pub(super) type DepthCell = Cell<DepthHistory>;

/// One speculative state per touched allocation. A failed group publishes nothing.
#[derive(Default)]
pub(super) struct GroupStates<'a> {
    pub(super) uploads: Uploads,
    pub(super) fences: super::fence::barrier::Pending,
    aliases: AliasChanges<'a>,
    has_tiles: bool,
    tiled_depths: depth::Pending,
    depths: BTreeMap<*const DepthCell, (&'a DepthCell, DepthHistory)>,
    queue: Option<QueueType>,
    touched: BTreeMap<*const Cell<Usage>, (&'a Tracking, Usage, enhanced::History)>,
}

impl<'a> GroupStates<'a> {
    fn previous_depth(&self, cell: &DepthCell) -> DepthHistory {
        self.depths
            .get(&std::ptr::from_ref(cell))
            .map_or_else(|| cell.get(), |v| v.1)
    }

    pub(super) fn check_depth(
        &self,
        source: &Color,
        pattern: Option<&SamplePositions>,
    ) -> Result<DepthHistory> {
        if source.depth_positions.is_some()
            && let Some(tiles) = source.image.tiled_resource()
        {
            return self.tiled_depths.check(tiles, pattern.copied());
        }
        let history = source
            .depth_positions
            .as_deref()
            .map_or(DepthHistory::Unwritten, |cell| self.previous_depth(cell));
        if let DepthHistory::Written(previous) = history
            && previous.as_ref() != pattern
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(history)
    }

    pub(super) fn discard_depth(&mut self, dest: &'a Color) -> Result<()> {
        if let Some(cell) = dest.depth_positions.as_deref() {
            if let Some(tiles) = dest.image.tiled_resource() {
                return self.tiled_depths.set(tiles, DepthHistory::Unwritten, false);
            }
            self.depths
                .insert(std::ptr::from_ref(cell), (cell, DepthHistory::Unwritten));
        }
        Ok(())
    }

    // Only changes of pattern need staging. A new depth clear or depth
    // copy makes the uncovered area undefined if its old pattern differs.
    pub(super) fn set_depth(
        &mut self,
        dest: &'a Color,
        pattern: Option<&SamplePositions>,
        predicated: bool,
    ) -> Result<()> {
        let cell = dest
            .depth_positions
            .as_deref()
            .ok_or(Error::INVALID_ARGUMENT)?;
        if pattern.is_some_and(|p| p.sample_count() != dest.image.sample_count()) {
            return Err(Error::INVALID_ARGUMENT);
        }
        if let Some(tiles) = dest.image.tiled_resource() {
            return self.tiled_depths.set(
                tiles,
                DepthHistory::Written(pattern.copied()),
                predicated,
            );
        }
        let previous = self.previous_depth(cell);
        let next = DepthHistory::Written(pattern.copied());
        if previous != next {
            // A skipped first write leaves no defined samples. Every
            // defined outcome therefore uses the requested pattern. An
            // overwrite can instead preserve a different, live pattern.
            if predicated && previous != DepthHistory::Unwritten {
                return Err(Error::UNSUPPORTED);
            }
            self.depths.insert(std::ptr::from_ref(cell), (cell, next));
        }
        Ok(())
    }

    pub(super) fn tile_leases(&self) -> Result<Vec<crate::graphics::tiled::TileBindings>> {
        let mut leases = Vec::new();
        if self.has_tiles {
            for (resource, _, _) in self.touched.values() {
                if let Some(tiles) = &resource.tiles
                    && let Some(binding) = tiles.pin()?
                {
                    leases.try_reserve(1).map_err(|_| Error::OUT_OF_MEMORY)?;
                    leases.push(binding);
                }
            }
        }
        Ok(leases)
    }

    pub(super) fn new(queue: QueueType) -> Self {
        Self {
            queue: Some(queue),
            ..Self::default()
        }
    }

    fn usage(&mut self, resource: &'a Tracking) -> &mut Usage {
        &mut self.entry(resource).1
    }

    fn entry(&mut self, resource: &'a Tracking) -> &mut (&'a Tracking, Usage, enhanced::History) {
        self.has_tiles |= resource.tiles.is_some();
        self.touched
            .entry(Rc::as_ptr(&resource.usage))
            .or_insert_with(|| (resource, resource.usage.get(), Default::default()))
    }

    // An opaque GPU address may select any accessible view. Looking it up
    // must not promote an unrelated resource or activate a placed alias.
    pub(super) fn indirect_inputs(
        &mut self,
        buffer: &'a Buffer,
        inputs: ResourceState,
    ) -> Result<u32> {
        let tracking = buffer.tracking();
        let usage = self
            .touched
            .get(&Rc::as_ptr(&tracking.usage))
            .map_or_else(|| tracking.usage.get(), |entry| entry.1);
        if usage.target.is_some()
            || usage.ownership.exclusive()
            || tracking.check_resident().is_err()
            || tracking
                .placement
                .as_ref()
                .is_some_and(|p| !p.can_acquire())
        {
            return Ok(0);
        }
        let rights = if usage.state == ResourceState::COMMON
            || inputs.read_only() && usage.promoted && usage.state.read_only()
        {
            inputs.0
        } else {
            usage.state.0 & inputs.0
        };
        if rights != 0 {
            let start = buffer.offset(0, buffer.size())?;
            self.uploads
                .use_range(buffer, start..start + buffer.size())?;
        }
        Ok(rights)
    }

    pub(super) fn access_buffer(
        &mut self,
        buffer: &'a Buffer,
        required: ResourceState,
    ) -> Result<()> {
        let start = buffer.offset(0, 0)?;
        self.access_buffer_range(buffer, required, start..start + buffer.size())
    }

    pub(super) fn access_buffer_range(
        &mut self,
        buffer: &'a Buffer,
        required: ResourceState,
        range: std::ops::Range<u32>,
    ) -> Result<()> {
        self.access(buffer.tracking(), required)?;
        self.uploads.use_range(buffer, range)
    }

    pub(super) fn transfer(
        &mut self,
        before: Option<&'a Tracking>,
        after: Option<&'a Tracking>,
    ) -> Result<()> {
        for resource in [before, after].into_iter().flatten() {
            let usage = self.usage(resource);
            if usage.target.is_some() || usage.ownership.exclusive() {
                return Err(Error::INVALID_ARGUMENT);
            }
        }
        self.aliases.barrier(
            before.and_then(|r| r.placement.as_deref()),
            after.and_then(|r| r.placement.as_deref()),
        )
    }

    // PRESERVE_LOCAL_SRV can be consumed in either graphics or compute.
    // Each actual descriptor use still validates its own stage independently.
    pub(super) fn access_pass(
        &mut self,
        resource: &'a Tracking,
        mut required: ResourceState,
    ) -> Result<()> {
        if required == ResourceState::PIXEL_SHADER_RESOURCE
            && self
                .usage(resource)
                .state
                .includes(ResourceState::NON_PIXEL_SHADER_RESOURCE)
        {
            required = ResourceState::NON_PIXEL_SHADER_RESOURCE;
        }
        self.access(resource, required)
    }

    pub(super) fn access(&mut self, resource: &'a Tracking, required: ResourceState) -> Result<()> {
        resource.check_resident()?;
        if let Some(placement) = &resource.placement {
            self.aliases.access(placement)?;
        }
        let queue = self.queue.unwrap_or(QueueType::Direct);
        let (_, usage, history) = self.entry(resource);
        if usage.target.is_some() || usage.ownership.exclusive() {
            return Err(Error::INVALID_ARGUMENT);
        }
        if history.access(resource.class, usage.layout, queue, required)?
            || usage.state.includes(required)
        {
            return Ok(());
        }
        if !resource.class.promotes(required) {
            return Err(Error::INVALID_ARGUMENT);
        }
        if usage.state == ResourceState::COMMON {
            usage.state = required;
            usage.promoted = true;
        } else if usage.promoted && usage.state.read_only() && required.read_only() {
            usage.state = usage.state | required;
        } else {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(())
    }

    pub(super) fn transition(
        &mut self,
        resource: &'a Tracking,
        before: ResourceState,
        after: ResourceState,
        transition: Transition,
        lane: u64,
    ) -> Result<()> {
        resource.check_resident()?;
        if let Some(placement) = &resource.placement {
            self.aliases.access(placement)?;
        }
        let (_, usage, history) = self.entry(resource);
        history.legacy(usage.layout.unwrap_or_default())?;
        if usage.ownership.exclusive() {
            return Err(Error::INVALID_ARGUMENT);
        }
        if usage.state != before {
            if usage.target.is_some()
                || usage.state != ResourceState::COMMON
                || !resource.class.promotes(before)
            {
                return Err(Error::INVALID_ARGUMENT);
            }
            usage.state = before;
        }
        let target = (enhanced::Split::Legacy(after), lane);
        match (transition, usage.target) {
            (Transition::Begin, None) => usage.target = Some(target),
            (Transition::End, Some(open)) if open == target => usage.target = None,
            (Transition::Full, None) => {}
            _ => return Err(Error::INVALID_ARGUMENT),
        }
        if transition != Transition::Begin {
            usage.layout = None;
            usage.state = after;
            usage.promoted = false;
        }
        if transition != Transition::Full
            && let Some(p) = &resource.placement
        {
            self.aliases.split(p, transition == Transition::Begin);
        }
        Ok(())
    }

    pub(super) fn publish(mut self, queue: QueueType) {
        self.tiled_depths.publish();
        for (cell, pattern) in self.depths.into_values() {
            cell.set(pattern);
        }
        for (resource, mut usage, _) in self.touched.into_values() {
            if let Some((enhanced::Split::Enhanced { layout, .. }, lane)) = usage.target {
                // A submission completes all cache work. Only a layout
                // transition can remain pending across the boundary.
                if resource.class.immutable() {
                    if let Some(placement) = &resource.placement {
                        self.aliases.split(placement, false);
                    }
                    usage.target = None;
                } else {
                    usage.target = Some((enhanced::Split::LayoutOnly(layout), lane));
                }
            }
            if usage.target.is_none()
                && match resource.class {
                    Class::Buffer { .. } => true,
                    Class::Feedback { flags } | Class::Texture { flags } => {
                        flags & 32 != 0
                            || queue == QueueType::Copy
                            || usage.promoted && usage.state.read_only()
                    }
                    Class::Upload | Class::Readback => false,
                }
            {
                usage = Usage {
                    ownership: usage.ownership,
                    layout: usage.layout,
                    ..Default::default()
                };
            }
            resource.usage.set(usage);
        }
        self.aliases.publish();
    }
}

#[cfg(test)]
mod tests {
    use super::{ResourceState as S, *};

    #[test]
    fn overlapping_ranges_stay_pinned_across_splits_and_interop() {
        let heap = Rc::new(alias::Heap::default());
        let placed = |start| {
            let mut resource = Tracking::new(Class::Buffer { flags: 4 }, S::COMMON).unwrap();
            resource.placement = Some(heap.place(start, 64));
            resource
        };
        let first = placed(0);
        let overlap = placed(32);
        let adjacent = placed(64);
        let mut group = GroupStates::default();
        group
            .transition(&first, S::COMMON, S::COPY_DEST, Transition::Begin, 1)
            .unwrap();
        group.publish(QueueType::Direct);

        let mut group = GroupStates::default();
        group.access(&adjacent, S::COPY_DEST).unwrap();
        assert!(group.access(&overlap, S::COPY_SOURCE).is_err());
        assert!(group.transfer(None, Some(&overlap)).is_err());
        assert!(!overlap.can_transfer(S::COMMON));
        let mut group = GroupStates::default();
        group
            .transition(&first, S::COMMON, S::COPY_DEST, Transition::End, 1)
            .unwrap();
        group.transfer(None, Some(&overlap)).unwrap();
        group.access(&overlap, S::COPY_SOURCE).unwrap();
        assert!(!overlap.can_transfer(S::COMMON));
        group.publish(QueueType::Direct);
        assert!(overlap.can_transfer(S::COMMON));

        let mut owner = Ownership {
            acquired: Some(7),
            checkout: None,
        };
        first.transfer(owner, S::COMMON);
        assert!(!overlap.can_transfer(S::COMMON));
        owner.checkout = Some(1);
        first.transfer(owner, S::COMMON);
        assert!(
            GroupStates::default()
                .access(&overlap, S::COPY_SOURCE)
                .is_err()
        );
        first.cancel_checkout();
        assert!(overlap.can_transfer(S::COMMON));
    }

    #[test]
    fn split_follows_the_physical_buffer_across_imports_and_rejection() {
        let image = BackBufferState::default();
        let first = Tracking::back_buffer(&image, true);
        let second = Tracking::back_buffer(&image, true);
        let mut group = GroupStates::default();
        group
            .transition(&first, S::PRESENT, S::RENDER_TARGET, Transition::Begin, 1)
            .unwrap();
        group.publish(QueueType::Direct);
        assert!(!image.is_presentable());
        let mut group = GroupStates::default();
        assert!(group.access(&second, S::COPY_SOURCE).is_err());
        assert!(
            group
                .transition(&second, S::PRESENT, S::COPY_SOURCE, Transition::End, 1)
                .is_err()
        );
        let mut group = GroupStates::default();
        group
            .transition(&second, S::PRESENT, S::RENDER_TARGET, Transition::End, 1)
            .unwrap();
        group.access(&first, S::RENDER_TARGET).unwrap();
        group.publish(QueueType::Direct);
        assert_eq!(first.state(), S::RENDER_TARGET);
        assert!(!image.is_presentable());
    }

    #[test]
    fn texture_flags_limit_transitions_and_depth_never_promotes() {
        let depth = Class::Texture { flags: 2 };
        assert!(depth.allows(S::DEPTH_READ | S::PIXEL_SHADER_RESOURCE));
        assert!(!depth.allows(S::DEPTH_WRITE | S::PIXEL_SHADER_RESOURCE));
        assert!(!depth.promotes(S::COPY_SOURCE));
        assert!(!depth.allows(S::RENDER_TARGET));
        let msaa = Class::Texture { flags: 9 };
        assert!(msaa.allows(S::RENDER_TARGET));
        assert!(msaa.allows(S::RESOLVE_SOURCE));
        assert!(msaa.allows(S::RESOLVE_DEST));
        assert!(depth.allows(S::RESOLVE_SOURCE));
        assert!(depth.allows(S::RESOLVE_DEST));
        assert!(!msaa.promotes(S::RESOLVE_SOURCE));
        assert!(!msaa.allows(S::PIXEL_SHADER_RESOURCE));
        assert!(!msaa.allows(S::UNORDERED_ACCESS));
        let buffer = Class::Buffer { flags: 1 };
        assert!(!buffer.allows(S::DEPTH_WRITE));
        assert!(buffer.allows(S::STREAM_OUT));
        assert!(buffer.promotes(S::RENDER_TARGET));
        assert!(!buffer.promotes(S::UNORDERED_ACCESS));
        assert!(!(Class::Buffer { flags: 4 }).allows(S::RENDER_TARGET));
    }

    #[test]
    fn promoted_reads_accumulate_until_group_decay_but_uploads_remain_fixed() {
        let src = Tracking::new(Class::Buffer { flags: 4 }, S::COMMON).unwrap();
        let upload = Tracking::new(Class::Upload, S::GENERIC_READ).unwrap();
        let mut group = GroupStates::default();
        group.access(&src, S::COPY_SOURCE).unwrap();
        group.access(&src, S::INDIRECT_ARGUMENT).unwrap();
        group.access(&upload, S::COPY_SOURCE).unwrap();
        assert!(group.access(&src, S::COPY_DEST).is_err());
        assert!(group.access(&upload, S::COPY_DEST).is_err());
        group.publish(QueueType::Direct);
        assert_eq!(src.state(), S::COMMON);
        assert_eq!(upload.state(), S::GENERIC_READ);
    }
}
