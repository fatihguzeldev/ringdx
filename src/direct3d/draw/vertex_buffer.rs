use super::*;

impl Device {
    pub fn draw_vertex_buffer(
        &mut self,
        r: &mut impl Renderer,
        p: Primitive,
        buffer: &VertexBuffer,
        first: usize,
        count: usize,
        indices: Option<&[u16]>,
    ) -> Result<()> {
        self.at_least(Version::V3)?;
        if self.class == DeviceClass::Rgb
            && buffer.descriptor().caps & BufferCaps::SYSTEM_MEMORY == 0
        {
            return Err(Direct3dError::INVALID_PARAMETERS);
        }
        if buffer
            .owner
            .is_some_and(|id| id != self.target.creator().id())
        {
            return Err(Direct3dError::INVALID_PARAMETERS);
        }
        VertexFormat::for_version(buffer.descriptor().fvf, self.version)?;
        let vertices = buffer.decoded()?;
        let end = first
            .checked_add(count)
            .ok_or(Direct3dError::INVALID_VERTEX)?;
        let selected = vertices
            .get(first..end)
            .ok_or(Direct3dError::INVALID_VERTEX)?;
        if indices.is_none()
            && buffer.descriptor().fvf & 0xe == 4
            && buffer.descriptor().caps & BufferCaps::OPTIMIZED != 0
            && self.clip.flags == 0
            && self.state.render[9] != 1
            && !selected.is_empty()
            && matches!(
                p,
                Primitive::Triangles | Primitive::Lines | Primitive::Points
            )
        {
            if !self.scene {
                return Err(Direct3dError::NOT_IN_SCENE);
            }
            if self.pending.is_some() {
                return Err(Direct3dError::IN_BEGIN);
            }
            let arity = match p {
                Primitive::Triangles => 3,
                Primitive::Lines => 2,
                _ => 1,
            };
            if !count.is_multiple_of(arity) {
                return Err(Direct3dError::INVALID_PRIMITIVE);
            }
            let viewport = self.viewport();
            let mut packet = self.resolve_packet(&self.state, viewport, p)?;
            let layout = buffer::GeometryLayout {
                viewport,
                target_size: [packet.target.width(), packet.target.height()],
                texcoords: packet
                    .stages
                    .each_ref()
                    .map(|s| (s.program.rgb != 0).then_some(s.coordinates)),
                fog: self.state.render[28] != 0,
            };
            let storage = buffer.prepared_vertices(layout, || {
                let all = self
                    .prepare(
                        &self.state,
                        viewport,
                        self.current.as_ref(),
                        Primitive::Points,
                        vertices.iter().copied().map(Ok),
                        None,
                    )
                    .ok()?;
                (all.indices.len() == vertices.len()).then(|| all.vertices.into())
            });
            if let Some(storage) = storage {
                packet.count = (count / arity) as u64;
                packet.submit_geometry(r, Some((&storage, first..end)))?;
                self.record_packet(&packet);
                return Ok(());
            }
        }
        self.input_draw(r, p, selected.iter().copied().map(Ok), indices)
    }
}
