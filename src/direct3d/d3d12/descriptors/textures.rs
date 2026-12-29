use super::super::texture::SampleRange;
use super::*;
use crate::graphics::modern::TextureDimension;

impl SampleRange {
    pub(super) fn sampled_view(
        self,
        t: &Texture,
        levels: Rc<[crate::graphics::Image]>,
    ) -> TextureView {
        TextureView {
            first_mip: self.mip,
            first_layer: self.layer,
            levels,
            layer_mips: None,
            aspect: self.aspect,
            dimension: self.dimension,
            depth_or_array_layers: self.layers,
            srgb: self.format.is_srgb(),
            components: self.components,
            resource_min_lod: (self.min_lod - self.mip as f32).max(0.),
            sample_pattern: t.sample_pattern(),
        }
    }
}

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
        view: TextureView,
        planes: Rc<[Rc<Color>]>,
    ) -> Result<()> {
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
        let (native, atlas, folding) = self.0.device.sampled_layer_limits();
        let samples = first.sample_count();
        let volume = array == TextureDimension::D3;
        // The renderer packs mixed indexed views, independent volume chains
        // and arrays beyond the physical layer limit. A homogeneous array
        // fitting natively does not need an atlas, regardless of plane width.
        let mut requires_atlas = volume || total_layers > native / samples;
        let fits = |w: u32, h: u32, r: SampleRange| {
            if volume && r.layers > atlas {
                return false;
            }
            w.max(h) <= atlas
                || folding
                    && declared.indexed
                    && crate::graphics::modern::atlas::Sheets::covering(
                        u64::from(w) * u64::from(h),
                        atlas,
                        native,
                    )
                    .is_some()
        };
        let mut fits_atlas = fits(width, height, base);
        let plane_count = |range: SampleRange| -> u32 {
            if volume {
                (0..range.levels)
                    .map(|mip| (range.layers >> mip).max(1))
                    .sum()
            } else {
                range.levels * range.layers
            }
        };
        let mut mixed_aspect = false;
        let mut variable_mips = false;
        let mut max_mips = base.levels;
        let mut count = plane_count(base);
        // Validate normalized ranges before allocating any layer storage.
        for (texture, range) in &layers[1..] {
            let next = self.validate_sampled(&declared, texture, *range)?;
            let [w, h, _] = texture.layout().extent(next.mip);
            variable_mips |= next.levels != base.levels;
            max_mips = max_mips.max(next.levels);
            count = count
                .checked_add(plane_count(next))
                .ok_or(Error::OUT_OF_MEMORY)?;
            mixed_aspect |= next.aspect != base.aspect;
            let mixed = [w, h] != [width, height] || variable_mips || next.format != base.format;
            if texture.sample_count() != samples
                || texture.sample_pattern() != first.sample_pattern()
                || mixed && !declared.indexed
            {
                return Err(Error::UNSUPPORTED);
            }
            requires_atlas |= mixed;
            fits_atlas &= fits(w, h, next);
        }
        // Never admit a late outlier just because the first plane fits.
        // Do not sum logical areas: overlapping views and mapped tiles
        // share storage after per-format placement on the renderer.
        if requires_atlas && !fits_atlas {
            return Err(Error::UNSUPPORTED);
        }
        if mixed_aspect {
            // Depth and color planes share the ordinary resource tracker.
            // A scalar color view can be sampled beside a depth SRV. A
            // stencil view requires its own tracker and UINT declaration.
            if !declared.indexed
                || layers.iter().any(|(_, range)| {
                    range.aspect == TextureAspect::Stencil
                        || range.format.comparison_unorm_bits().is_none()
                })
            {
                return Err(Error::UNSUPPORTED);
            }
            base.aspect = TextureAspect::Depth;
        }
        // Capture the planes directly in mip-major order. Layered views
        // should not require two temporary allocations per descriptor.
        let count = count as usize;
        let mut layer_mips = (variable_mips && !volume).then(|| {
            layers
                .iter()
                .flat_map(|(_, r)| std::iter::repeat_n(r.levels as u8, r.layers as usize))
                .collect()
        });
        let mut planes = Vec::new();
        planes
            .try_reserve_exact(count)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        let mut levels = Vec::new();
        levels
            .try_reserve_exact(count)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        if volume {
            // Consecutive volumes have independent shrinking Z extents.
            // The last base slice of each volume terminates its span.
            let mut ends = vec![0; total_layers as usize];
            let mut end = 0;
            for (texture, range) in layers {
                if range.layer != 0 || range.layers != texture.layout().depth(range.mip) {
                    return Err(Error::INVALID_ARGUMENT);
                }
                end += range.layers as usize;
                ends[end - 1] = range.levels as u8;
                for mip in 0..range.levels {
                    for z in 0..(range.layers >> mip).max(1) {
                        let plane = texture.slice(range.mip + mip, z)?;
                        levels.push(plane.color.view_image(range.format)?);
                        planes.push(plane.color);
                    }
                }
            }
            layer_mips = Some(ends.into());
        } else {
            for mip in 0..max_mips {
                for (texture, range) in layers {
                    if mip >= range.levels {
                        continue;
                    }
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
        }
        base.dimension = array;
        base.layer = 0;
        base.layers = total_layers;
        let mut view = base.sampled_view(first, levels.into());
        view.layer_mips = layer_mips;
        // Sampler specialization checks whether any view is clamped.
        // The shader reads the exact minimum from each selector.
        view.resource_min_lod = maximum_clamp;
        self.bind_sampled(&declared, view, planes.into())
    }
}
