use super::*;

// Draw-order locality avoids hashing caller addresses. Every hit still checks the
// live bytes because applications can edit any of the streams between calls.
const MAX_DRAWS: usize = 16_384;
const MAX_BYTES: usize = 16 * 1024 * 1024;

#[derive(Default)]
pub(in crate::direct3d) struct Cache {
    entries: Vec<Entry>,
    next: usize,
    bytes: usize,
}

#[derive(Clone, Copy, PartialEq)]
struct Layout {
    geometry: GeometryLayout,
    primitive: Primitive,
    flat: bool,
    indexed: bool,
}

struct Entry {
    id: Option<PreparedGeometryId>,
    layout: Layout,
    position: Vec<[u8; 16]>,
    diffuse: Vec<[u8; 4]>,
    order: Vec<u16>,
    vertices: Vec<DrawVertex>,
    indices: Vec<u32>,
    count: u64,
}

// Stream::span has already checked the last vertex and the minimum stride.
fn fields<const N: usize>(bytes: &[u8], stride: usize) -> impl ExactSizeIterator<Item = &[u8; N]> {
    bytes
        .chunks(stride)
        .map(|vertex| vertex.first_chunk::<N>().unwrap())
}

// Compare the three fields or indices of a single triangle at their native widths.
fn compare_three<T: PartialEq>(saved: &[T], source: &[T]) -> Option<bool> {
    match (saved, source) {
        ([a, b, c], [x, y, z]) => Some(a == x && b == y && c == z),
        _ => None,
    }
}

fn same_field<const N: usize>(saved: &[[u8; N]], source: &[u8], stride: usize) -> bool {
    if stride == N {
        compare_three(saved, source.as_chunks::<N>().0)
            .unwrap_or_else(|| crate::graphics::same_bytes(saved.as_flattened(), source))
    } else {
        same_padded(saved, source, stride)
    }
}

// Keep the strided loop out of the common contiguous comparison.
#[inline(never)]
fn same_padded<const N: usize>(saved: &[[u8; N]], source: &[u8], stride: usize) -> bool {
    fields::<N>(source, stride).eq(saved)
}

fn snapshot<const N: usize>(source: &[u8], stride: usize) -> Vec<[u8; N]> {
    if stride == N {
        return source.as_chunks::<N>().0.to_vec();
    }
    fields::<N>(source, stride).copied().collect()
}

impl Entry {
    fn same_geometry(
        &self,
        layout: Layout,
        positions: &[u8],
        stride: usize,
        order: &[u16],
    ) -> bool {
        self.layout == layout
            && compare_three(&self.order, order).unwrap_or_else(|| self.order == order)
            && same_field(&self.position, positions, stride)
    }

    fn refresh_colors(&mut self, colors: &[u8], stride: usize, count: usize) -> bool {
        if same_field(&self.diffuse, colors, stride) {
            return true;
        }
        // Flat shading and clipping append derived vertices. Rebuild their colors
        // through normal preparation when the source-to-vertex mapping changed.
        if self.vertices.len() != count {
            return false;
        }
        self.id = PreparedGeometryId::allocate();
        for ((vertex, saved), &color) in self
            .vertices
            .iter_mut()
            .zip(&mut self.diffuse)
            .zip(fields::<4>(colors, stride))
        {
            vertex.color = transform::argb(u32::from_le_bytes(color));
            *saved = color;
        }
        true
    }

    fn size(&self) -> usize {
        self.position.capacity() * 16
            + self.diffuse.capacity() * 4
            + self.order.capacity() * 2
            + self.vertices.capacity() * size_of::<DrawVertex>()
            + self.indices.capacity() * 4
    }
}

impl Cache {
    pub(in crate::direct3d) fn end_scene(&mut self) {
        for entry in self.entries.drain(self.next.min(self.entries.len())..) {
            self.bytes -= entry.size();
        }
        self.next = 0;
    }

    fn available(&self, slot: usize) -> usize {
        MAX_BYTES - self.bytes + self.entries.get(slot).map_or(0, Entry::size)
    }

    fn store(&mut self, slot: usize, entry: Entry) {
        self.bytes += entry.size();
        if let Some(previous) = self.entries.get_mut(slot) {
            self.bytes -= previous.size();
            *previous = entry;
        } else {
            debug_assert_eq!(slot, self.entries.len());
            self.entries.push(entry);
        }
    }
}

impl Device {
    pub fn draw_strided(
        &mut self,
        r: &mut impl Renderer,
        primitive: Primitive,
        fvf: u32,
        streams: &StridedVertices,
        count: usize,
        indices: Option<&[u16]>,
    ) -> Result<()> {
        self.at_least(Version::V3)?;
        // For XYZRHW + diffuse, the source bytes and screen layout determine
        // all prepared vertices, including those produced by clipping.
        if fvf != 0x44
            || !(1..=u16::MAX as usize).contains(&count)
            || self.clip.flags != 0
            || !self.scene
            || self.pending.is_some()
            || self.strided.next >= MAX_DRAWS
            || self.strided.next > self.strided.entries.len()
        {
            let format = VertexFormat::for_version(fvf, self.version)?;
            return self.input_draw(
                r,
                primitive,
                format.decode_strided(streams, count)?.into_iter().map(Ok),
                indices,
            );
        }
        let slot = self.strided.next;
        let position = streams
            .position
            .as_ref()
            .ok_or(Direct3dError::INVALID_VERTEX)?;
        let diffuse = streams
            .diffuse
            .as_ref()
            .ok_or(Direct3dError::INVALID_VERTEX)?;
        let positions = position.span(count, 16)?;
        let colors = diffuse.span(count, 4)?;
        let order = indices.unwrap_or_default();
        let viewport = self.viewport();
        let layout = |geometry| Layout {
            geometry,
            primitive,
            flat: self.state.render[9] == 1,
            indexed: indices.is_some(),
        };
        let fog = self.state.render[28] != 0;
        let clipping = self.clipping_enabled(&self.state);
        let cached = self.strided.entries.get(slot);
        if let Some(draw_state) = self.state.untextured.get()
            && draw_state.topology == primitive.topology()
            && let Some(entry) = cached
        {
            let geometry = GeometryLayout {
                viewport,
                texcoords: [None; 2],
                fog,
                clipping,
                ..entry.layout.geometry
            };
            if entry.same_geometry(layout(geometry), positions, position.stride, order)
                && same_field(&entry.diffuse, colors, diffuse.stride)
            {
                // The source bytes already passed vertex validation. Surface leases,
                // flips, depth attachments and the viewport are live at every draw.
                let (target, depth) = self.draw_attachments(viewport)?;
                Self::check_depth(&self.state, draw_state, depth.as_ref())?;
                if geometry.target_size == [target.width(), target.height()] {
                    self.texture_readback = None;
                    if !entry.indices.is_empty() {
                        DrawSettings::from_state(&self.state, draw_state).issue(
                            r,
                            &target,
                            depth.as_ref(),
                            Geometry::Stream(&entry.vertices, &entry.indices, entry.id),
                            Default::default(),
                        )?;
                    }
                    let count = entry.count;
                    self.record_primitives(primitive, count);
                    self.strided.next += 1;
                    return Ok(());
                }
            }
        }

        let format = VertexFormat::for_version(fvf, self.version)?;
        let source_size = (count * (16 + 4)).saturating_add(size_of_val(order));
        let mut packet = match self.resolve_packet(&self.state, viewport, primitive) {
            Ok(packet) => packet,
            Err(error) => {
                // Legacy callers see malformed vertex data before target or state errors.
                format.decode_strided(streams, count)?;
                return Err(error);
            }
        };
        let layout = layout(packet.geometry_layout(viewport, fog, clipping));
        if let Some(entry) = self.strided.entries.get_mut(slot)
            && entry.same_geometry(layout, positions, position.stride, order)
            && entry.refresh_colors(colors, diffuse.stride, count)
        {
            packet.count = entry.count;
            packet.submit_geometry(
                r,
                Geometry::Stream(&entry.vertices, &entry.indices, entry.id),
                &mut self.texture_readback,
            )?;
            self.record_packet(&packet);
            self.strided.next += 1;
            return Ok(());
        }
        self.prepare_geometry(
            &mut packet,
            &self.state,
            viewport,
            self.current.as_ref(),
            format.decode_strided(streams, count)?.into_iter().map(Ok),
            indices,
        )?;
        let prepared_bytes =
            packet.vertices.capacity() * size_of::<DrawVertex>() + packet.indices.capacity() * 4;
        let cacheable = source_size.saturating_add(prepared_bytes) <= self.strided.available(slot);
        let id = if cacheable {
            PreparedGeometryId::allocate()
        } else {
            None
        };
        self.finish_packet(r, &packet, id)?;
        if cacheable {
            self.strided.store(
                slot,
                Entry {
                    id,
                    layout,
                    position: snapshot(positions, position.stride),
                    diffuse: snapshot(colors, diffuse.stride),
                    order: order.to_vec(),
                    vertices: packet.vertices,
                    indices: packet.indices,
                    count: packet.count,
                },
            );
        }
        self.strided.next += 1;
        Ok(())
    }
}

#[cfg(test)]
#[test]
fn snapshots_compare_vertex_fields_across_strides() {
    let mut padded = [1, 2, 3, 4, 0, 0, 5, 6, 7, 8];
    let saved = snapshot::<4>(&padded, 6);
    assert_eq!(saved, [[1, 2, 3, 4], [5, 6, 7, 8]]);
    assert!(same_field(&saved, saved.as_flattened(), 4));
    padded[4] = 0xff;
    assert!(same_field(&saved, &padded, 6));
    assert!(!same_field(&saved, &padded[..4], 6));
    padded[9] = 0xff;
    assert!(!same_field(&saved, &padded, 6));
}
