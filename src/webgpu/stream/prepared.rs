use crate::graphics::PreparedGeometryId;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::webgpu) struct PreparedSlot {
    pub id: PreparedGeometryId,
    pub first_vertex: u32,
    pub first_index: u32,
}

#[derive(Default)]
pub(in crate::webgpu) struct PreparedSlots {
    slots: Vec<PreparedSlot>,
    next: usize,
}

impl PreparedSlots {
    pub(in crate::webgpu) fn reuse(&mut self, slot: PreparedSlot) -> bool {
        if self.slots.get(self.next) != Some(&slot) {
            return false;
        }
        self.next += 1;
        true
    }

    // Call only once both stream appends have succeeded. Untagged draws consume
    // stream space but need no record. Matching both starts excludes any earlier
    // writes in this batch because both streams append in order.
    pub(in crate::webgpu) fn record(&mut self, slot: PreparedSlot) {
        const MAX_SLOTS: usize = 256 * 1024 / size_of::<PreparedSlot>();
        if let Some(previous) = self.slots.get_mut(self.next) {
            *previous = slot;
        } else if self.next < MAX_SLOTS && self.slots.try_reserve(1).is_ok() {
            self.slots.push(slot);
        } else {
            return;
        }
        self.next += 1;
    }

    pub(in crate::webgpu) fn finish(&mut self) {
        // Even one anonymous draw may have overwritten every unvisited old slot.
        self.slots.truncate(self.next);
        self.next = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::{PreparedGeometryId, PreparedSlot, PreparedSlots};
    use crate::webgpu::stream::Mirror;

    #[derive(Default)]
    struct Batch {
        slots: PreparedSlots,
        vertices: Mirror,
        indices: Mirror,
    }

    impl Batch {
        fn draw(
            &mut self,
            id: Option<PreparedGeometryId>,
            vertices: &[u8],
            indices: &[u8],
        ) -> bool {
            let slot = id.map(|id| PreparedSlot {
                id,
                first_vertex: self.vertices.used as u32 / 4,
                first_index: self.indices.used as u32 / 4,
            });
            if slot.is_some_and(|s| self.slots.reuse(s)) {
                self.vertices.reuse(vertices.len());
                self.indices.reuse(indices.len());
                return true;
            }
            self.vertices.append(vertices);
            self.indices.append(indices);
            if let Some(s) = slot {
                self.slots.record(s);
            }
            false
        }

        fn submit(&mut self) {
            self.slots.finish();
            self.vertices.finish(0);
            self.indices.finish(0);
        }
    }

    #[test]
    fn prepared_slots_require_both_offsets_and_the_exact_snapshot() {
        let mut slots = PreparedSlots::default();
        let saved = PreparedSlot {
            id: PreparedGeometryId::allocate().unwrap(),
            first_vertex: 3,
            first_index: 4,
        };
        slots.record(saved);
        slots.finish();
        assert!(!slots.reuse(PreparedSlot {
            first_vertex: 6,
            ..saved
        }));
        assert!(!slots.reuse(PreparedSlot {
            first_index: 8,
            ..saved
        }));
        assert!(!slots.reuse(PreparedSlot {
            id: PreparedGeometryId::allocate().unwrap(),
            ..saved
        }));
        assert!(slots.reuse(saved));
    }

    #[test]
    fn anonymous_overwrites_and_shorter_batches_discard_old_proofs() {
        let a = PreparedGeometryId::allocate();
        let b = PreparedGeometryId::allocate();
        let mut batch = Batch::default();
        let va = [1; 8];
        let ia = [2; 4];
        let vb = [3; 8];
        let ib = [4; 4];
        assert!(!batch.draw(a, &va, &ia));
        assert!(!batch.draw(b, &vb, &ib));
        batch.submit();
        assert!(batch.draw(a, &va, &ia));
        assert!(batch.draw(b, &vb, &ib));
        assert!(batch.vertices.dirty.is_empty() && batch.indices.dirty.is_empty());
        batch.submit();

        // A shorter command list can overwrite the entire prior frame.
        batch.draw(None, &[9; 48], &[9; 16]);
        batch.submit();
        assert!(!batch.draw(a, &va, &ia));
        assert!(!batch.draw(b, &vb, &ib));
        assert_eq!(&batch.vertices.bytes[..16], [va, vb].concat());
        assert_eq!(&batch.indices.bytes[..8], [ia, ib].concat());
        batch.submit();
        assert!(batch.draw(a, &va, &ia));
        batch.submit();
        assert!(batch.draw(a, &va, &ia));
        assert!(!batch.draw(b, &vb, &ib));
        // A larger frame re-uploads the intact reused prefix to the new buffer.
        batch.draw(None, &[8; 64], &[6; 32]);
        batch.vertices.upload_all();
        batch.indices.upload_all();
        assert_eq!(batch.vertices.dirty[0], 0..80);
        assert_eq!(batch.indices.dirty[0], 0..40);
        assert_eq!(&batch.vertices.bytes[..16], [va, vb].concat());
        assert_eq!(&batch.indices.bytes[..8], [ia, ib].concat());
    }
}
