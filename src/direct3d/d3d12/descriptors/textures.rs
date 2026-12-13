use super::super::texture::SampleRange;
use super::*;
use crate::graphics::modern::TextureDimension;

impl ShaderTable {
    pub(super) fn sampled_planes(
        &self,
        declared: &TextureUse,
        t: &Texture,
        range: SampleRange,
    ) -> Result<(TextureView, Rc<[Rc<Color>]>)> {
        if !self.0.device.same_device(&t.color.device)
            || t.lease.as_ref().is_some_and(|b| !b.shader_input())
            || t.flags() & 8 != 0
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let range = t.sample_range(range)?;
        check_texture(declared, t, range)?;
        let planes = t.sample_planes(range)?;
        let view = TextureView {
            levels: planes.iter().map(|p| p.image.clone()).collect(),
            aspect: range.aspect,
            dimension: range.dimension,
            depth_or_array_layers: range.layers,
            srgb: t.format().is_srgb(),
            components: range.components,
            resource_min_lod: (range.min_lod - range.mip as f32).max(0.),
            sample_pattern: t.sample_pattern(),
        };
        Ok((view, planes))
    }

    pub(in crate::direct3d::d3d12) fn layer_limit(&self) -> u32 {
        self.0.device.texture_array_layers()
    }

    pub(in crate::direct3d::d3d12) fn bind_texture_layers(
        &self,
        slot: u32,
        layers: &[(Texture, SampleRange)],
    ) -> Result<()> {
        let Some((first, range)) = layers.first() else {
            return self.write_sampled_view(slot, None);
        };
        let (stage, textures, _) = self.0.shader.sampled();
        let mut declared = *textures
            .iter()
            .find(|v| {
                v.stage == stage && v.slot == slot && v.dimension == TextureDimension::D2Array
            })
            .ok_or(Error::INVALID_ARGUMENT)?;
        declared.dimension = TextureDimension::D2;
        let (mut view, initial) = self.sampled_planes(&declared, first, *range)?;
        let mut sources = Vec::with_capacity(layers.len());
        sources.push(initial);
        for (texture, range) in &layers[1..] {
            let (next, planes) = self.sampled_planes(&declared, texture, *range)?;
            if next.components != view.components
                || next.aspect != view.aspect
                || next.resource_min_lod != view.resource_min_lod
                || next.levels.len() != view.levels.len()
                || texture.format() != first.format()
                || next.levels[0].width() != view.levels[0].width()
                || next.levels[0].height() != view.levels[0].height()
            {
                return Err(Error::UNSUPPORTED);
            }
            sources.push(planes);
        }
        // The renderer expects all layers of mip zero before mip one.
        let mut planes = Vec::with_capacity(view.levels.len() * sources.len());
        for mip in 0..view.levels.len() {
            planes.extend(sources.iter().map(|source| source[mip].clone()));
        }
        view.dimension = TextureDimension::D2Array;
        view.depth_or_array_layers = layers.len() as u32;
        view.levels = planes.iter().map(|p| p.image.clone()).collect();
        self.update(
            Register::Resource,
            slot,
            Some(Retained::Texture(planes.into())),
            |views| set(&mut views.textures, slot, Some(view)),
        )
    }
}
