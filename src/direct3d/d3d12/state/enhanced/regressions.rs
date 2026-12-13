// ExecuteCommandLists is a cache visibility boundary. Cross-scope splits
// only carry texture layout, and immutable resources need no layout work.
use super::super::GroupStates;
use super::*;

fn split(resource: &Tracking, begin: bool, layout: u32) -> Result<()> {
    let b = Barrier {
        before: Scope {
            sync: if begin { 1 } else { SPLIT },
            access: COMMON,
        },
        after: Scope {
            sync: if begin { SPLIT } else { 1 },
            access: SOURCE,
        },
        layout: [COMMON, layout],
        discard: false,
    };
    b.validate(QueueType::Direct, Some(resource))?;
    let mut group = GroupStates::default();
    group.enhanced(Some(resource), b, 1)?;
    group.publish(QueueType::Direct);
    Ok(())
}

#[test]
fn enhanced_unmatched_immutable_begins_expire_with_the_scope() {
    for class in [Class::Buffer { flags: 0 }, Class::Texture { flags: 32 }] {
        let r = Tracking::new(class, S::COMMON).unwrap();
        split(&r, true, COMMON).unwrap();
        GroupStates::default().access(&r, S::COPY_SOURCE).unwrap();
    }
}

#[test]
fn enhanced_unmatched_immutable_ends_are_unused() {
    for class in [Class::Buffer { flags: 0 }, Class::Texture { flags: 32 }] {
        let r = Tracking::new(class, S::COMMON).unwrap();
        split(&r, false, COMMON).unwrap();
    }
}

#[test]
fn enhanced_cross_scope_split_changes_only_layout() {
    let r = Tracking::new(Class::Texture { flags: 0 }, S::COMMON).unwrap();
    // GENERIC_READ permits copy-source and shader-resource accesses.
    split(&r, true, 1).unwrap();
    let b = Barrier {
        before: Scope {
            sync: SPLIT,
            access: COMMON,
        },
        after: Scope {
            sync: 1,
            access: SOURCE,
        },
        layout: [COMMON, 1],
        discard: false,
    };
    b.validate(QueueType::Direct, Some(&r)).unwrap();
    let mut group = GroupStates::default();
    group.enhanced(Some(&r), b, 1).unwrap();
    group.access(&r, S::PIXEL_SHADER_RESOURCE).unwrap();
    assert!(group.access(&r, S::COPY_DEST).is_err());
}

#[test]
fn enhanced_common_copy_dest_does_not_persist_as_legacy_state() {
    let r = Tracking::new(Class::Texture { flags: 0 }, S::COMMON).unwrap();
    r.initial_layout(COMMON).unwrap();
    let mut group = GroupStates::default();
    group.access(&r, S::COPY_DEST).unwrap();
    group.publish(QueueType::Direct);
    GroupStates::default()
        .access(&r, S::PIXEL_SHADER_RESOURCE)
        .unwrap();
}

#[test]
fn enhanced_simultaneous_texture_allows_barrier_free_uav_writes() {
    let r = Tracking::new(Class::Texture { flags: 32 | 4 }, S::COMMON).unwrap();
    r.initial_layout(COMMON).unwrap();
    let mut group = GroupStates::default();
    group.access(&r, S::UNORDERED_ACCESS).unwrap();
    group.publish(QueueType::Direct);
    GroupStates::default().access(&r, S::COPY_SOURCE).unwrap();
}

#[test]
fn enhanced_unmatched_buffer_split_releases_alias_hold_at_submission() {
    let heap = std::rc::Rc::new(super::super::alias::Heap::default());
    let mut resource = Tracking::new(Class::Buffer { flags: 0 }, S::COMMON).unwrap();
    resource.placement = Some(heap.place(0, 32));
    let mut alias = Tracking::new(Class::Buffer { flags: 0 }, S::COMMON).unwrap();
    alias.placement = Some(heap.place(0, 32));
    split(&resource, true, COMMON).unwrap();
    GroupStates::default().access(&alias, S::COPY_DEST).unwrap();
}

#[test]
fn simultaneous_color_promotes_render_target_and_decays_in_legacy_mode() {
    let resource = Tracking::new(Class::Texture { flags: 32 | 1 }, S::COMMON).unwrap();
    let mut g = GroupStates::default();
    g.access(&resource, S::RENDER_TARGET).unwrap();
    g.publish(QueueType::Direct);
    assert_eq!(resource.state(), S::COMMON);
    resource.initial_layout(COMMON).unwrap();
    let mut g = GroupStates::default();
    g.access(&resource, S::RENDER_TARGET).unwrap();
    g.access(&resource, S::PIXEL_SHADER_RESOURCE).unwrap();
}
