//! Enhanced barriers keep texture layout across submissions. Cache visibility
//! and sync scopes have only ExecuteCommandLists lifetime.
use super::{Class, Error, QueueType, ResourceState as S, Result, Tracking, Transition};

// D3D12_BARRIER_ACCESS is not D3D12_RESOURCE_STATES. In particular, vertex
// and constant buffers split into two bits and all shader reads share one.
const VERTEX: u32 = 1;
const CONSTANT: u32 = 2;
const INDEX: u32 = 4;
const TARGET: u32 = 8;
const UAV: u32 = 16;
const DEPTH_WRITE: u32 = 32;
const DEPTH_READ: u32 = 64;
const SHADER: u32 = 128;
const STREAM: u32 = 256;
const INDIRECT: u32 = 512;
const DEST: u32 = 1024;
const SOURCE: u32 = 2048;
const RESOLVE_DEST: u32 = 4096;
const RESOLVE_SOURCE: u32 = 8192;
const NO_ACCESS: u32 = 1 << 31;
const COMMON: u32 = 0;
pub(crate) const UNDEFINED: u32 = u32::MAX;
const SPLIT: u32 = 1 << 31;
const COPY: u32 = DEST | SOURCE;
const RESOLVE: u32 = RESOLVE_DEST | RESOLVE_SOURCE;
const DEPTH: u32 = DEPTH_READ | DEPTH_WRITE;
const BUFFER: u32 = VERTEX | CONSTANT | INDEX | STREAM | INDIRECT;
const ALL: u32 = BUFFER | COPY | RESOLVE | DEPTH | TARGET | UAV | SHADER;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Scope {
    pub sync: u32,
    pub access: u32,
}

#[derive(Clone, Copy)]
pub(crate) struct Barrier {
    pub before: Scope,
    pub after: Scope,
    pub layout: [u32; 2],
    pub discard: bool,
}

fn layout_access(layout: u32, kind: QueueType) -> Option<u32> {
    use QueueType::*;
    let compatible = match kind {
        Direct => matches!(layout, 0..=10 | 18..=23 | 31 | UNDEFINED),
        Compute => matches!(layout, 0 | 1 | 3 | 6..=8 | 24..=29 | 31 | UNDEFINED),
        Copy => layout == 0,
        Bundle | VideoProcess => false,
    };
    compatible.then_some(match layout {
        0 => SHADER | COPY,
        18 | 24 => SHADER | COPY | UAV,
        1 | 25 => SHADER | SOURCE,
        19 | 31 => SHADER | SOURCE | DEPTH_READ | RESOLVE_SOURCE,
        2 => TARGET,
        3 | 20 | 26 => UAV,
        4 => DEPTH,
        5 => DEPTH_READ,
        6 | 21 | 27 => SHADER,
        7 | 22 | 28 => SOURCE,
        8 | 23 | 29 => DEST,
        9 => RESOLVE_SOURCE,
        10 => RESOLVE_DEST,
        _ => 0,
    })
}

impl Class {
    fn access_mask(self) -> u32 {
        match self {
            Self::Upload => VERTEX | CONSTANT | INDEX | SHADER | INDIRECT | SOURCE | RESOLVE_SOURCE,
            Self::Readback => DEST | RESOLVE_DEST,
            Self::Feedback { .. } => COPY | RESOLVE | UAV,
            Self::Buffer { flags } | Self::Texture { flags } => {
                let mut mask = COPY | RESOLVE;
                if matches!(self, Self::Buffer { .. }) {
                    mask |= BUFFER;
                }
                if flags & 1 != 0 {
                    mask |= TARGET;
                }
                if flags & 2 != 0 {
                    mask |= DEPTH;
                }
                if flags & 4 != 0 {
                    mask |= UAV;
                }
                if flags & 8 == 0 {
                    mask |= SHADER;
                }
                mask
            }
        }
    }

    pub(super) fn immutable(self) -> bool {
        match self {
            Self::Buffer { .. } | Self::Upload | Self::Readback => true,
            Self::Feedback { flags } | Self::Texture { flags } => flags & 32 != 0,
        }
    }
}

impl Tracking {
    fn initial_layout(&self, layout: u32) -> Result<()> {
        // Newly allocated resources have no prior queue-specific access.
        // Queue-specific layouts are legal, but restrict the first use.
        let mask = layout_access(layout, QueueType::Direct)
            .or_else(|| layout_access(layout, QueueType::Compute))
            .ok_or(Error::INVALID_ARGUMENT)?;
        if self.class.immutable() && layout != COMMON
            || layout != UNDEFINED && mask & self.class.access_mask() == 0
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let mut usage = self.usage.get();
        usage.layout = Some(layout);
        self.usage.set(usage);
        Ok(())
    }
}

impl super::super::Texture {
    pub(crate) fn initial_layout(&self, layout: u32) -> Result<()> {
        for plane in self.planes() {
            for tracker in plane.trackers() {
                tracker.initial_layout(layout)?;
            }
        }
        Ok(())
    }
}

impl super::super::feedback::Map {
    pub(crate) fn initial_layout(&self, layout: u32) -> Result<()> {
        for tracker in self.states() {
            tracker.initial_layout(layout)?;
        }
        Ok(())
    }
}

impl Scope {
    fn compatible(self, kind: QueueType, mask: u32) -> bool {
        let (syncs, allowed) = match kind {
            QueueType::Direct => (0xbeff, ALL),
            QueueType::Compute => (0xba81, CONSTANT | UAV | SHADER | INDIRECT | COPY),
            QueueType::Copy => (0x201, COPY),
            QueueType::Bundle | QueueType::VideoProcess => return false,
        };
        if self.access != NO_ACCESS && self.access & !(mask & allowed) != 0 {
            return false;
        }
        match self.sync {
            0 => return self.access == NO_ACCESS,
            SPLIT => return true,
            s if s & !syncs != 0 => return false,
            s if s & 1 != 0 || self.access == NO_ACCESS => return true,
            _ => {}
        }
        // Aggregate DRAW and ALL_SHADING include the indicated finer scopes.
        const DRAW: u32 = 2;
        const SHADING: u32 = 0x1000;
        const NON_PIXEL: u32 = 0x2000;
        const VERTEX_STAGE: u32 = DRAW | 8 | SHADING | NON_PIXEL;
        const SHADERS: u32 = VERTEX_STAGE | 16 | 128;
        [
            (VERTEX | STREAM, VERTEX_STAGE),
            (CONSTANT | SHADER, SHADERS),
            (INDEX, DRAW | 4),
            (TARGET, DRAW | 64),
            (UAV, SHADERS | 0x8000),
            (DEPTH, DRAW | 32),
            (INDIRECT, 0x800),
            (COPY, 0x200),
            (RESOLVE, 0x400),
        ]
        .into_iter()
        .all(|(access, sync)| self.access & access == 0 || self.sync & sync != 0)
    }
}

impl Barrier {
    pub(in crate::direct3d::d3d12) fn validate(
        self,
        kind: QueueType,
        resource: Option<&Tracking>,
    ) -> Result<()> {
        let class = resource.map(|r| r.class);
        let texture = matches!(class, Some(Class::Texture { .. } | Class::Feedback { .. }));
        let access = class.map_or(ALL, Class::access_mask);
        if kind == QueueType::Compute
            && self.layout.contains(&31)
            && self.layout[0] != self.layout[1]
            || self.before.sync == SPLIT && self.after.sync == SPLIT
            || resource.is_none() && [self.before.sync, self.after.sync].contains(&SPLIT)
            || self.discard && (!texture || self.layout[0] != UNDEFINED)
            || !texture && self.layout != [0, 0]
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        for (scope, layout) in [self.before, self.after].into_iter().zip(self.layout) {
            if !scope.compatible(kind, access) {
                return Err(Error::INVALID_ARGUMENT);
            }
            if !texture {
                continue;
            }
            let mask = layout_access(layout, kind).ok_or(Error::INVALID_ARGUMENT)?;
            if layout == UNDEFINED {
                if self.layout != [UNDEFINED; 2] && scope.access != NO_ACCESS {
                    return Err(Error::INVALID_ARGUMENT);
                }
            } else if class.is_some_and(Class::immutable) {
                if layout != 0 {
                    return Err(Error::INVALID_ARGUMENT);
                }
            } else if mask & access == 0 || scope.access != NO_ACCESS && scope.access & !mask != 0 {
                return Err(Error::INVALID_ARGUMENT);
            }
        }
        Ok(())
    }

    fn transition(self) -> Transition {
        if self.after.sync == SPLIT {
            Transition::Begin
        } else if self.before.sync == SPLIT {
            Transition::End
        } else {
            Transition::Full
        }
    }
}

fn required_access(state: S) -> u32 {
    let mut mask = state.0 & (STREAM | INDIRECT | COPY | RESOLVE);
    if state.0 & S::VERTEX_AND_CONSTANT_BUFFER.0 != 0 {
        mask |= VERTEX | CONSTANT;
    }
    mask |= (state.0 & 0x3e) << 1;
    if state.0 & 0xc0 != 0 {
        mask |= SHADER;
    }
    mask
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Split {
    Legacy(S),
    LayoutOnly([u32; 2]),
    Enhanced { layout: [u32; 2], access: [u32; 2] },
}

#[derive(Default)]
pub(super) struct History {
    accesses: u32,
    after: Option<Scope>,
}

fn expand(sync: u32) -> u32 {
    if sync & 1 != 0 {
        return u32::MAX;
    }
    let mut expanded = sync;
    if sync & 2 != 0 {
        expanded |= 0x7c;
    }
    if sync & 0x1000 != 0 {
        expanded |= 0x2010;
    }
    if expanded & 0x2000 != 0 {
        expanded |= 0x88;
    }
    expanded
}

impl History {
    // Access is checked in terms of actual uses, not legacy promotion. The
    // latter is retained until the app selects enhanced barriers.
    pub(super) fn access(
        &mut self,
        class: Class,
        layout: Option<u32>,
        queue: QueueType,
        state: S,
    ) -> Result<bool> {
        let mut required = required_access(state);
        let enhanced = layout.is_some() || self.after.is_some();
        if enhanced {
            let mut allowed = class.access_mask();
            if !class.immutable() {
                allowed &= layout_access(layout.unwrap_or(COMMON), queue)
                    .ok_or(Error::INVALID_ARGUMENT)?;
            }
            if let Some(scope) = self.after
                && scope.access != COMMON
            {
                allowed &= scope.access;
            }
            // Legacy callers cannot distinguish vertex and constant reads.
            if required & (VERTEX | CONSTANT) != 0 && allowed & (VERTEX | CONSTANT) != 0 {
                required &= allowed | !(VERTEX | CONSTANT);
            }
            if required & !allowed != 0 {
                return Err(Error::INVALID_ARGUMENT);
            }
        }
        self.accesses |= required;
        Ok(enhanced)
    }

    fn before(&self, before: Scope, transition: Transition) -> Result<()> {
        if transition == Transition::End {
            return Ok(());
        }
        if let Some(after) = self.after
            && (after.sync == 0
                || expand(after.sync) & !expand(before.sync) != 0
                || after.access == NO_ACCESS && before.access != NO_ACCESS)
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let writes = TARGET | UAV | DEPTH_WRITE | STREAM | DEST | RESOLVE_DEST;
        if before.sync == 0 && (self.after.is_some() || self.accesses != 0)
            || before.access != COMMON
                && before.access != NO_ACCESS
                && self.accesses & writes & !before.access != 0
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(())
    }

    fn global(&mut self, barrier: Barrier) {
        if self
            .after
            .is_some_and(|s| s.access == NO_ACCESS || s.sync == 0)
        {
            return;
        }
        let matched = if barrier.before.access == COMMON {
            self.accesses
        } else {
            self.accesses & barrier.before.access
        };
        if matched == 0 {
            return;
        }
        // A global flush of a given cache does not make unrelated writes
        // visible. Retain their bits for validation of the next barrier.
        self.accesses &= !matched;
        let mut after = barrier.after;
        if self.accesses != 0 && after.access != COMMON {
            after.access = (after.access & !NO_ACCESS) | self.accesses;
        }
        self.after = Some(after);
    }

    pub(super) fn legacy(&mut self, layout: u32) -> Result<()> {
        if layout != COMMON
            || self
                .after
                .is_some_and(|a| a.access != COMMON || a.sync == 0)
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        *self = Self::default();
        Ok(())
    }
}

impl<'a> super::GroupStates<'a> {
    // A self-copy is one simultaneous access, never a promotion to two
    // conflicting legacy states. Its source and destination must be disjoint.
    pub(in crate::direct3d::d3d12) fn copy_in_place(
        &mut self,
        resource: &'a Tracking,
    ) -> Result<()> {
        let (_, usage, history) = self.entry(resource);
        if usage.state != S::COMMON || !matches!(usage.layout, None | Some(0 | 18 | 24)) {
            return Err(Error::INVALID_ARGUMENT);
        }
        history.after.get_or_insert(Scope {
            sync: 0x200,
            access: COPY,
        });
        self.access(resource, S::COPY_DEST | S::COPY_SOURCE)
    }

    pub(in crate::direct3d::d3d12) fn enhanced(
        &mut self,
        resource: Option<&'a Tracking>,
        barrier: Barrier,
        lane: u64,
    ) -> Result<()> {
        let Some(resource) = resource else {
            // All backend passes share one ordered encoder. A global cache
            // flush makes matching writes visible without changing layouts.
            for (_, usage, history) in self.touched.values_mut() {
                if usage.target.is_none() && (usage.state == S::COMMON || usage.promoted) {
                    history.global(barrier);
                }
            }
            if barrier.before.access == COMMON && barrier.after.access == COMMON {
                self.aliases.barrier(None, None)?;
            }
            return Ok(());
        };
        resource.check_resident()?;
        let transition = barrier.transition();
        let immutable = resource.class.immutable();
        let queue = self.queue.unwrap_or(QueueType::Direct);
        let (_, usage, history) = self.entry(resource);
        if usage.ownership.exclusive()
            || !immutable && usage.state != S::COMMON && !usage.promoted
            || barrier.layout[0] != UNDEFINED && barrier.layout[0] != usage.layout.unwrap_or(COMMON)
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let access = [barrier.before.access, barrier.after.access];
        let target = (
            Split::Enhanced {
                layout: barrier.layout,
                access,
            },
            lane,
        );
        let layout_only = usage.target == Some((Split::LayoutOnly(barrier.layout), lane));
        match (transition, usage.target) {
            (Transition::Begin, None) => usage.target = Some(target),
            (Transition::End, Some(open)) if open == target || layout_only => usage.target = None,
            (Transition::End, None) if immutable => return Ok(()),
            (Transition::Full, None) => {}
            _ => return Err(Error::INVALID_ARGUMENT),
        }
        history.before(barrier.before, transition)?;
        if barrier.layout == [UNDEFINED; 2] && !immutable {
            let mask = layout_access(usage.layout.unwrap_or(COMMON), queue)
                .ok_or(Error::INVALID_ARGUMENT)?;
            if access.into_iter().any(|a| a != NO_ACCESS && a & !mask != 0) {
                return Err(Error::INVALID_ARGUMENT);
            }
        }
        if transition != Transition::Begin {
            usage.layout = Some(if barrier.layout == [UNDEFINED; 2] {
                usage.layout.unwrap_or(COMMON)
            } else {
                barrier.layout[1]
            });
            usage.promoted = false;
            if !matches!(resource.class, Class::Upload | Class::Readback) {
                usage.state = S::COMMON;
            }
            history.after = Some(if layout_only {
                Scope {
                    access: COMMON,
                    ..barrier.after
                }
            } else {
                barrier.after
            });
            history.accesses = 0;
        }
        if let Some(p) = &resource.placement {
            self.aliases.access(p)?;
            if transition != Transition::Full {
                self.aliases.split(p, transition == Transition::Begin);
            }
            if transition != Transition::Begin && barrier.after.access == NO_ACCESS {
                self.aliases.barrier(Some(p), None)?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::GroupStates;
    use super::*;

    fn barrier(layout: [u32; 2], access: [u32; 2]) -> Barrier {
        Barrier {
            layout,
            before: Scope {
                sync: 1,
                access: access[0],
            },
            after: Scope {
                sync: 1,
                access: access[1],
            },
            discard: false,
        }
    }

    #[test]
    fn enhanced_layouts_and_sync_must_match_the_queue_and_usage() {
        let texture = Tracking::new(Class::Texture { flags: 1 }, S::COMMON).unwrap();
        let valid = |b: Barrier, q| b.validate(q, Some(&texture)).is_ok();
        let mut b = barrier([0, 2], [0, TARGET]);
        assert!(valid(b, QueueType::Direct));
        assert!(!valid(b, QueueType::Compute));
        assert!(!valid(b, QueueType::Copy));
        b.after.sync = 0x200;
        assert!(!valid(b, QueueType::Direct));
        b.after.sync = 0x40;
        assert!(valid(b, QueueType::Direct));
        b.before.sync = 0;
        assert!(!valid(b, QueueType::Direct));
        b.before.access = NO_ACCESS;
        assert!(valid(b, QueueType::Direct));
        assert!(!valid(barrier([0, 3], [0, UAV]), QueueType::Direct));
        assert!(!valid(barrier([0, 6], [0, SOURCE]), QueueType::Direct));
        assert!(!valid(barrier([0, 24], [0, SOURCE]), QueueType::Direct));
        assert!(valid(barrier([0, 24], [0, SOURCE]), QueueType::Compute));
    }

    #[test]
    fn enhanced_global_flush_preserves_unrelated_accesses() {
        let b = Tracking::new(Class::Buffer { flags: 4 }, S::COMMON).unwrap();
        let mut g = GroupStates::default();
        g.enhanced(Some(&b), barrier([0, 0], [COMMON, SOURCE | UAV]), 1)
            .unwrap();
        g.access(&b, S::COPY_SOURCE).unwrap();
        g.access(&b, S::UNORDERED_ACCESS).unwrap();
        g.enhanced(None, barrier([0, 0], [SOURCE, SHADER]), 1)
            .unwrap();
        assert!(
            g.enhanced(Some(&b), barrier([0, 0], [SHADER, DEST]), 1)
                .is_err()
        );
        g.enhanced(None, barrier([0, 0], [UAV, NO_ACCESS]), 1)
            .unwrap();
        assert!(g.access(&b, S::UNORDERED_ACCESS).is_err());
        g.enhanced(None, barrier([0, 0], [COMMON, COMMON]), 1)
            .unwrap();
        assert!(g.access(&b, S::COPY_SOURCE).is_err());
        g.enhanced(Some(&b), barrier([0, 0], [NO_ACCESS, SOURCE]), 1)
            .unwrap();
        g.access(&b, S::COPY_SOURCE).unwrap();
    }

    #[test]
    fn enhanced_compute_may_read_direct_generic_layout_but_cannot_transition_it() {
        let t = Tracking::new(Class::Texture { flags: 0 }, S::COMMON).unwrap();
        let init = barrier([0, 31], [COMMON, SOURCE]);
        assert!(init.validate(QueueType::Compute, Some(&t)).is_err());
        init.validate(QueueType::Direct, Some(&t)).unwrap();
        let mut g = GroupStates::default();
        g.enhanced(Some(&t), init, 1).unwrap();
        g.publish(QueueType::Direct);
        let mut g = GroupStates::new(QueueType::Compute);
        g.access(&t, S::COPY_SOURCE).unwrap();
        barrier([31, 31], [SOURCE, SHADER])
            .validate(QueueType::Compute, Some(&t))
            .unwrap();
        assert!(
            barrier([31, 0], [SOURCE, COMMON])
                .validate(QueueType::Compute, Some(&t))
                .is_err()
        );
    }

    #[test]
    fn enhanced_split_matches_the_lane_layout_and_both_access_masks() {
        let texture = Tracking::new(Class::Texture { flags: 1 }, S::COMMON).unwrap();
        let mut b = barrier([0, 2], [COMMON, TARGET]);
        b.after.sync = SPLIT;
        let mut g = GroupStates::default();
        g.enhanced(Some(&texture), b, 1).unwrap();
        assert!(g.access(&texture, S::COPY_SOURCE).is_err());
        let mut wrong = b;
        wrong.before.sync = SPLIT;
        wrong.after.sync = 1;
        wrong.before.access = SOURCE;
        assert!(g.enhanced(Some(&texture), wrong, 1).is_err());
        g.publish(QueueType::Direct);
        b.before.sync = SPLIT;
        b.after.sync = 1;
        assert!(
            GroupStates::default()
                .enhanced(Some(&texture), b, 2)
                .is_err()
        );
        b.before.access = SOURCE; // Cache scopes expired at submission.
        let mut g = GroupStates::default();
        g.enhanced(Some(&texture), b, 1).unwrap();
        g.access(&texture, S::RENDER_TARGET).unwrap();
        g.publish(QueueType::Direct);
        assert!(!texture.can_transfer(S::COMMON));
        let mut g = GroupStates::default();
        g.access(&texture, S::RENDER_TARGET).unwrap();
        assert!(g.access(&texture, S::COPY_SOURCE).is_err());
        assert!(
            g.transition(&texture, S::COMMON, S::COPY_DEST, Transition::Full, 1)
                .is_err()
        );
        g.enhanced(Some(&texture), barrier([2, 0], [TARGET, COMMON]), 1)
            .unwrap();
        g.transition(&texture, S::COMMON, S::COPY_DEST, Transition::Full, 1)
            .unwrap();
        g.publish(QueueType::Direct);
        assert_eq!(texture.state(), S::COPY_DEST);
    }

    #[test]
    fn enhanced_access_visibility_ends_at_submission_boundaries() {
        let buf = Tracking::new(Class::Buffer { flags: 4 }, S::COMMON).unwrap();
        let mut g = GroupStates::default();
        let mut b = barrier([0, 0], [NO_ACCESS, DEST]);
        b.before.sync = 0;
        g.enhanced(Some(&buf), b, 1).unwrap();
        g.access(&buf, S::COPY_DEST).unwrap();
        assert!(g.access(&buf, S::COPY_SOURCE).is_err());
        assert!(g.enhanced(Some(&buf), b, 1).is_err());
        g.enhanced(None, barrier([0, 0], [DEST, SOURCE]), 1)
            .unwrap();
        g.access(&buf, S::COPY_SOURCE).unwrap();
        b = barrier([0, 0], [SOURCE, NO_ACCESS]);
        b.after.sync = 0;
        g.enhanced(Some(&buf), b, 1).unwrap();
        assert!(g.access(&buf, S::COPY_SOURCE).is_err());
        assert!(
            g.enhanced(Some(&buf), barrier([0, 0], [NO_ACCESS, SOURCE]), 1)
                .is_err()
        );
        g.publish(QueueType::Direct);
        GroupStates::default().access(&buf, S::COPY_DEST).unwrap();
    }
}

#[cfg(test)]
mod regressions;
