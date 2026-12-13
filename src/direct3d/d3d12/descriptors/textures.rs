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
        declared: &TextureUse,
        t: &Texture,
        range: SampleRange,
        levels: Rc<[crate::graphics::Image]>,
        planes: Rc<[Rc<Color>]>,
        resource_min_lod: f32,
    ) -> Result<()> {
        let view = TextureView {
            first_mip: range.mip,
            first_layer: range.layer,
            levels,
            aspect: range.aspect,
            dimension: range.dimension,
            depth_or_array_layers: range.layers,
            srgb: range.format.is_srgb(),
            components: range.components,
            resource_min_lod,
            sample_pattern: t.sample_pattern(),
        };
        self.update(
            Register::Resource,
            declared.slot,
            Some(Retained::Texture(planes, declared.feedback_uavs)),
            |views| set(&mut views.textures, declared.slot, Some(view)),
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

    pub(in crate::direct3d::d3d12) fn bind_texture_layers(
        &self,
        slot: u32,
        layers: &[(Texture, SampleRange)],
        mut declared: TextureUse,
        total_layers: u32,
        maximum_clamp: f32,
    ) -> Result<()> {
        let Some((first, range)) = layers.first() else {
            return self.write_sampled_view(slot, None);
        };
        let array = declared.dimension;
        declared.dimension = range.dimension;
        let mut base = self.validate_sampled(&declared, first, *range)?;
        let [width, height, _] = first.layout().extent(base.mip);
        let (native, atlas) = self.0.device.sampled_layer_limits();
        let samples = first.sample_count();
        let oversized = total_layers > native / samples;
        let block = base.format.block_extent();
        let footprint = |w: u32, h: u32, n: u32| {
            u64::from(w.next_multiple_of(block))
                * u64::from(h.next_multiple_of(block))
                * u64::from(n)
        };
        let mut mixed = false;
        let mut texels = footprint(width, height, base.layers);
        // Validate normalized ranges before allocating any layer storage.
        for (texture, range) in &layers[1..] {
            let next = self.validate_sampled(&declared, texture, *range)?;
            let [w, h, _] = texture.layout().extent(next.mip);
            mixed |= [w, h] != [width, height];
            if next.aspect != base.aspect
                || next.levels != base.levels
                || texture.sample_count() != samples
                || texture.sample_pattern() != first.sample_pattern()
                || !base.format.shares_indexed_sampling(next.format)
                || ((mixed || next.format != base.format)
                    && (!declared.indexed || width.max(height).max(w).max(h) > atlas))
            {
                return Err(Error::UNSUPPORTED);
            }
            if oversized {
                texels += footprint(w, h, next.layers);
            }
        }
        // Budget a single atlas sheet for views beyond the native layer limit.
        // Equal rectangles must fit whole rows. Mixed placement is determined
        // by the renderer, which sorts the actual planes independently.
        if oversized {
            let capacity = (atlas / width.next_multiple_of(block))
                .saturating_mul(atlas / height.next_multiple_of(block));
            if texels * u64::from(samples) > u64::from(atlas).pow(2)
                || !mixed && total_layers > capacity / samples
            {
                return Err(Error::UNSUPPORTED);
            }
        }
        // Capture the planes directly in mip-major order. Layered views
        // should not require two temporary allocations per descriptor.
        let count = base.levels as usize * total_layers as usize;
        let mut planes = Vec::new();
        planes
            .try_reserve_exact(count)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        let mut levels = Vec::new();
        levels
            .try_reserve_exact(count)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        for mip in 0..base.levels {
            for (texture, range) in layers {
                // A cube contributes six consecutive faces at every mip.
                let stride = texture.layout().mips;
                let first = range.layer * stride + range.mip + mip;
                for face in 0..range.layers {
                    let plane = texture.subresource(first + face * stride)?;
                    levels.push(plane.color.view_image(range.format)?);
                    planes.push(plane.color);
                }
            }
        }
        base.dimension = array;
        base.layer = 0;
        base.layers = total_layers;
        self.bind_sampled(
            &declared,
            first,
            base,
            levels.into(),
            planes.into(),
            // Sampler specialization needs to know whether any view is
            // clamped. The shader reads the exact minimum from each row.
            maximum_clamp,
        )
    }
}
