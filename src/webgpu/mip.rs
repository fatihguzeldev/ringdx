use super::{Renderer, Result, image};
use crate::graphics::{Image, RenderError};
use std::collections::HashMap;

mod generate;
pub(super) use generate::generation_format;

const CACHE_BYTES: u64 = 64 * 1024 * 1024;
pub(super) const FILTERED_KEY_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rg16Float;
type Key = (u8, Vec<u64>, bool);
struct Chain {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    revisions: Vec<u64>,
    bytes: u64,
    used: u64,
}
#[derive(Default)]
pub(super) struct Cache {
    views: HashMap<Key, Chain>,
    key_pipeline: Option<wgpu::RenderPipeline>,
    generation: HashMap<wgpu::TextureFormat, wgpu::RenderPipeline>,
    tick: u64,
}
impl Cache {
    pub fn prune(&mut self, resident: impl Fn(&u64) -> bool) {
        self.views
            .retain(|(_, ids, _), _| ids.iter().all(&resident));
    }
    pub fn bytes(&self) -> u64 {
        self.views.values().map(|v| v.bytes).sum()
    }
    fn make_room(&mut self, bytes: u64) -> bool {
        let mut evicted = false;
        let mut total = self.bytes();
        while total + bytes > CACHE_BYTES || self.views.len() >= 128 {
            let Some((old, _)) = self.views.iter().min_by_key(|(_, view)| view.used) else {
                break;
            };
            let old = old.clone();
            total -= self.views.remove(&old).unwrap().bytes;
            evicted = true;
        }
        evicted
    }
}
impl Renderer {
    // Faces and mip levels can each be rendered into, locked or restored. Rebuild
    // only changed subresources and order their copies before the next sampling draw.
    pub(super) fn mip_view(
        &mut self,
        head: &Image,
        rest: &[Image],
        faces: u8,
        filtered_key: bool,
    ) -> Result<(wgpu::TextureView, bool)> {
        if rest.is_empty() && faces == 0 && !filtered_key {
            return Ok((self.gpu(head)?.view, true));
        }
        self.live()?;
        let images = || std::iter::once(head).chain(rest);
        if images().any(Image::leased) {
            return Err(RenderError::WouldBlock);
        }
        let key = (
            faces,
            images().map(Image::id).collect::<Vec<_>>(),
            filtered_key,
        );
        let layers = if faces == 0 { 1 } else { 6 };
        let present = faces.count_ones().max(1);
        if faces & !0x3f != 0
            || layers == 6 && head.width() != head.height()
            || !(key.1.len() as u32).is_multiple_of(present)
        {
            return Err(RenderError::InvalidCall);
        }
        let count = key.1.len() as u32 / present;
        if count > 32 - head.width().max(head.height()).leading_zeros() {
            return Err(RenderError::InvalidCall);
        }
        self.mip_views.tick = self.mip_views.tick.wrapping_add(1);
        let tick = self.mip_views.tick;
        if let Some(chain) = self.mip_views.views.get_mut(&key)
            && chain
                .revisions
                .iter()
                .copied()
                .eq(images().map(Image::revision))
        {
            chain.used = tick;
            return Ok((chain.view.clone(), true));
        }
        let mut copies = Vec::new();
        let mut bytes = 0;
        for (n, level) in images().enumerate() {
            let mip = n as u32 % count;
            let face = n as u32 / count;
            if level.width() != (head.width() >> mip).max(1)
                || level.height() != (head.height() >> mip).max(1)
                || level.format().is_depth()
            {
                return Err(RenderError::InvalidCall);
            }
            if face == 0 {
                bytes +=
                    u64::from(level.width()) * u64::from(level.height()) * 4 * u64::from(layers);
            }
            if self
                .mip_views
                .views
                .get(&key)
                .is_none_or(|c| c.revisions[n] != level.revision())
            {
                let layer = if faces == 0 {
                    0
                } else {
                    (0..6)
                        .filter(|n| faces & (1 << n) != 0)
                        .nth(face as usize)
                        .unwrap()
                };
                copies.push((
                    mip,
                    layer,
                    self.gpu(level)?,
                    image::extent(level.width(), level.height()),
                ));
            }
        }
        self.flush()?;
        let mut chain = self.mip_views.views.remove(&key).unwrap_or_else(|| {
            let texture = self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("legacy sampled subresources"),
                size: wgpu::Extent3d {
                    depth_or_array_layers: layers,
                    ..image::extent(head.width(), head.height())
                },
                mip_level_count: count,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: if filtered_key {
                    FILTERED_KEY_FORMAT
                } else {
                    image::COLOR
                },
                usage: wgpu::TextureUsages::TEXTURE_BINDING
                    | if filtered_key {
                        wgpu::TextureUsages::RENDER_ATTACHMENT
                    } else {
                        wgpu::TextureUsages::COPY_DST
                    },
                view_formats: &[],
            });
            let view = texture.create_view(&wgpu::TextureViewDescriptor {
                dimension: Some(if faces == 0 {
                    wgpu::TextureViewDimension::D2
                } else {
                    wgpu::TextureViewDimension::Cube
                }),
                ..Default::default()
            });
            Chain {
                texture,
                view,
                revisions: Vec::new(),
                bytes,
                used: tick,
            }
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        if filtered_key {
            let pipeline = self
                .mip_views
                .key_pipeline
                .get_or_insert_with(|| self.shaders.filtered_key_pipeline(&self.device));
            // A missing cube face was zero coverage in the original mask. Preserve its
            // contribution even at a seamless edge adjoining a present face.
            if chain.revisions.is_empty() && faces != 0 && faces != 0x3f {
                for layer in (0..6).filter(|n| faces & (1 << n) == 0) {
                    for mip in 0..count {
                        key_mask_pass(&mut encoder, &chain.texture, layer, mip, None);
                    }
                }
            }
            for (mip, layer, src, _) in copies {
                key_mask_pass(
                    &mut encoder,
                    &chain.texture,
                    layer,
                    mip,
                    Some((
                        pipeline,
                        src.sampled.as_ref().ok_or(RenderError::Unsupported)?,
                    )),
                );
            }
        } else {
            for (mip, layer, src, extent) in copies {
                let mut to = chain.texture.as_image_copy();
                to.mip_level = mip;
                to.origin.z = layer;
                encoder.copy_texture_to_texture(src.texture.as_image_copy(), to, extent);
            }
        }
        self.queue.submit([encoder.finish()]);
        let view = chain.view.clone();
        let mut bind_group_cacheable = bytes <= CACHE_BYTES;
        if bind_group_cacheable {
            if self.mip_views.make_room(bytes) {
                // An earlier view contributing to this bind group may just have been evicted.
                bind_group_cacheable = false;
                self.sampler_groups.clear();
            }
            chain.used = tick;
            chain.revisions.clear();
            chain.revisions.extend(images().map(Image::revision));
            self.mip_views.views.insert(key, chain);
        }
        Ok((view, bind_group_cacheable))
    }
}

fn key_mask_pass(
    encoder: &mut wgpu::CommandEncoder,
    dest: &wgpu::Texture,
    layer: u32,
    mip: u32,
    source: Option<(&wgpu::RenderPipeline, &wgpu::BindGroup)>,
) {
    let view = dest.create_view(&wgpu::TextureViewDescriptor {
        dimension: Some(wgpu::TextureViewDimension::D2),
        base_mip_level: mip,
        mip_level_count: Some(1),
        base_array_layer: layer,
        array_layer_count: Some(1),
        ..Default::default()
    });
    let keyed = wgpu::Color {
        r: 1.,
        g: -32768.,
        b: 0.,
        a: 1.,
    };
    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("filtered color-key mask"),
        color_attachments: &[Some(super::attachment(&view, Some(keyed)))],
        ..Default::default()
    });
    if let Some((pipeline, group)) = source {
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, group, &[]);
        pass.draw(0..3, 0..1);
    }
}
