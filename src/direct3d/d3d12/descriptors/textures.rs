use super::super::texture::SampleRange;
use super::*;

impl ShaderTable {
    pub(super) fn validate_sampled(
        &self,
        declared: &TextureUse,
        t: &Texture,
        range: SampleRange,
    ) -> Result<SampleRange> {
        if !self.0.device.same_device(&t.color.device)
            || t.lease.as_ref().is_some_and(|b| !b.shader_input())
            || t.flags() & 8 != 0
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let range = t.sample_range(range)?;
        check_texture(declared, t, range)?;
        Ok(range)
    }

    pub(super) fn bind_sampled(
        &self,
        slot: u32,
        t: &Texture,
        range: SampleRange,
        planes: Rc<[Rc<Color>]>,
        feedback_uavs: u64,
        resource_min_lod: f32,
    ) -> Result<()> {
        let view = TextureView {
            first_mip: range.mip,
            first_layer: range.layer,
            levels: planes.iter().map(|p| p.image.clone()).collect(),
            aspect: range.aspect,
            dimension: range.dimension,
            depth_or_array_layers: range.layers,
            srgb: t.format().is_srgb(),
            components: range.components,
            resource_min_lod,
            sample_pattern: t.sample_pattern(),
        };
        self.update(
            Register::Resource,
            slot,
            Some(Retained::Texture(planes, feedback_uavs)),
            |views| set(&mut views.textures, slot, Some(view)),
        )
    }

    pub(in crate::direct3d::d3d12) fn layer_declaration(&self, slot: u32) -> Result<TextureUse> {
        let (stage, textures, _) = self.0.shader.sampled();
        textures
            .iter()
            .find(|v| v.stage == stage && v.slot == slot)
            .copied()
            .ok_or(Error::INVALID_ARGUMENT)
    }

    pub(in crate::direct3d::d3d12) fn layer_limit(&self, texture: &Texture, mip: u32) -> u32 {
        let [w, h, _] = texture.layout().extent(mip);
        let block = texture.format().block_extent();
        self.0.device.sampled_layer_limit(
            [w.next_multiple_of(block), h.next_multiple_of(block)],
            texture.sample_count(),
        )
    }

    pub(in crate::direct3d::d3d12) fn bind_texture_layers(
        &self,
        slot: u32,
        layers: &[(Texture, SampleRange)],
        mut declared: TextureUse,
        total_layers: u32,
    ) -> Result<()> {
        let Some((first, range)) = layers.first() else {
            return self.write_sampled_view(slot, None);
        };
        let array = declared.dimension;
        declared.dimension = range.dimension;
        let mut base = self.validate_sampled(&declared, first, *range)?;
        // Validate normalized ranges before allocating any layer storage.
        let min_lod = |view: SampleRange| (view.min_lod - view.mip as f32).max(0.);
        for (texture, range) in &layers[1..] {
            let next = self.validate_sampled(&declared, texture, *range)?;
            if next.components != base.components
                || next.aspect != base.aspect
                || min_lod(next) != min_lod(base)
                || next.levels != base.levels
                || texture.sample_count() != first.sample_count()
                || texture.sample_pattern() != first.sample_pattern()
                || texture.format() != first.format()
            {
                return Err(Error::UNSUPPORTED);
            }
        }
        // Capture the planes directly in mip-major order. Layered views
        // should not require two temporary allocations per descriptor.
        let mut planes = Vec::new();
        planes
            .try_reserve_exact(base.levels as usize * total_layers as usize)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        for mip in 0..base.levels {
            let mut extent = None;
            for (texture, range) in layers {
                // A cube contributes six consecutive faces at every mip.
                let stride = texture.layout().mips;
                let first = range.layer * stride + range.mip + mip;
                for face in 0..range.layers {
                    let plane = texture.subresource(first + face * stride)?;
                    if *extent.get_or_insert(plane.extent()) != plane.extent() {
                        return Err(Error::UNSUPPORTED);
                    }
                    planes.push(plane.color);
                }
            }
        }
        base.dimension = array;
        base.layer = 0;
        base.layers = total_layers;
        self.bind_sampled(
            slot,
            first,
            base,
            planes.into(),
            declared.feedback_uavs,
            min_lod(base),
        )
    }
}
