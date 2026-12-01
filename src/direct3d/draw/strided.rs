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
    strides: [usize; 2],
    indexed: bool,
}

struct Entry {
    layout: Layout,
    position: Vec<u8>,
    diffuse: Vec<u8>,
    order: Vec<u16>,
    vertices: Vec<DrawVertex>,
    indices: Vec<u32>,
    count: u64,
}

impl Entry {
    fn same_geometry(&self, layout: Layout, positions: &[u8], order: &[u16]) -> bool {
        self.layout == layout
            && self.order == order
            && crate::graphics::same_bytes(&self.position, positions)
    }

    fn refresh_colors(&mut self, colors: &[u8], count: usize) -> bool {
        if crate::graphics::same_bytes(&self.diffuse, colors) {
            return true;
        }
        // Flat shading and clipping append derived vertices. Rebuild their colors
        // through normal preparation when the source-to-vertex mapping changed.
        if self.vertices.len() != count {
            return false;
        }
        for (vertex, color) in self
            .vertices
            .iter_mut()
            .zip(colors.chunks(self.layout.strides[1]))
        {
            vertex.color = transform::argb(u32::from_le_bytes(color[..4].try_into().unwrap()));
        }
        self.diffuse.copy_from_slice(colors);
        true
    }

    fn size(&self) -> usize {
        self.position.capacity()
            + self.diffuse.capacity()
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
            strides: [position.stride, diffuse.stride],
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
            if entry.same_geometry(layout(geometry), positions, order)
                && crate::graphics::same_bytes(&entry.diffuse, colors)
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
                            Geometry::Stream(&entry.vertices, &entry.indices),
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
        // Do not retain a large stride's padding or a one-off oversized mesh.
        let source_size = positions
            .len()
            .saturating_add(colors.len())
            .saturating_add(size_of_val(order));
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
            && entry.same_geometry(layout, positions, order)
            && entry.refresh_colors(colors, count)
        {
            packet.count = entry.count;
            packet.submit_geometry(
                r,
                Geometry::Stream(&entry.vertices, &entry.indices),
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
        self.finish_packet(r, &packet)?;
        let prepared_bytes =
            packet.vertices.capacity() * size_of::<DrawVertex>() + packet.indices.capacity() * 4;
        if source_size.saturating_add(prepared_bytes) <= self.strided.available(slot) {
            self.strided.store(
                slot,
                Entry {
                    layout,
                    position: positions.to_vec(),
                    diffuse: colors.to_vec(),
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
