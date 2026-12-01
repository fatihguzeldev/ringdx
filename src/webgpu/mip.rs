use super::{Renderer, Result, image};
use crate::graphics::{Image, RenderError};
use std::collections::HashMap;

const CACHE_BYTES: u64 = 64 * 1024 * 1024;
type Key = (u8, Vec<u64>);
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
    tick: u64,
}
impl Cache {
    pub fn prune(&mut self, resident: impl Fn(&u64) -> bool) {
        self.views.retain(|(_, ids), _| ids.iter().all(&resident));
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
    ) -> Result<(wgpu::TextureView, bool)> {
        if rest.is_empty() && faces == 0 {
            return Ok((self.gpu(head)?.view, true));
        }
        self.live()?;
        let images = || std::iter::once(head).chain(rest);
        if images().any(Image::leased) {
            return Err(RenderError::WouldBlock);
        }
        let key = (faces, images().map(Image::id).collect::<Vec<_>>());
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
                    self.gpu(level)?.texture,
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
                format: image::COLOR,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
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
        for (mip, layer, src, extent) in copies {
            let mut to = chain.texture.as_image_copy();
            to.mip_level = mip;
            to.origin.z = layer;
            encoder.copy_texture_to_texture(src.as_image_copy(), to, extent);
        }
        self.queue.submit([encoder.finish()]);
        let view = chain.view.clone();
        let cacheable = bytes <= CACHE_BYTES;
        if cacheable {
            if self.mip_views.make_room(bytes) {
                self.sampler_groups.clear();
            }
            chain.used = tick;
            chain.revisions.clear();
            chain.revisions.extend(images().map(Image::revision));
            self.mip_views.views.insert(key, chain);
        }
        Ok((view, cacheable))
    }
}
