//! The D3D11 side of a legacy D3D9 shared texture, on the same WebGPU queue.
use super::{Error, Result, SharedResources, SharedToken, sharing::SharedBacking};
use crate::graphics::{BlitCompletion, Clear, Image, Renderer};
use std::{collections::VecDeque, rc::Rc};

#[derive(Clone)]
pub struct Texture2D11 {
    _backing: Rc<SharedBacking>,
    image: Image,
    device: Rc<()>,
}

impl Texture2D11 {
    pub fn image(&self) -> &Image {
        &self.image
    }
    pub fn format(&self) -> u32 {
        const DXGI_FORMAT_R8G8B8A8_UNORM: u32 = 28;
        DXGI_FORMAT_R8G8B8A8_UNORM
    }
}
pub struct SharedContext11 {
    adapter: [u8; 16],
    device: Rc<()>,
    pending: VecDeque<(Image, [f32; 4])>,
}

impl SharedContext11 {
    pub fn new(adapter: [u8; 16]) -> Self {
        Self {
            adapter,
            device: Rc::new(()),
            pending: VecDeque::new(),
        }
    }
    pub fn open_shared_resource(
        &self,
        resources: &SharedResources,
        token: SharedToken,
    ) -> Result<Texture2D11> {
        let backing = resources.lookup(token, self.adapter)?;
        let image = backing.interop_image()?;
        Ok(Texture2D11 {
            _backing: backing,
            image,
            device: self.device.clone(),
        })
    }
    pub fn clear_render_target_view(
        &mut self,
        target: &Texture2D11,
        color: [f32; 4],
    ) -> Result<()> {
        if !Rc::ptr_eq(&self.device, &target.device) {
            return Err(Error::INVALID_CALL);
        }
        self.pending
            .try_reserve(1)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        // A queued command owns only GPU storage. It does not extend the reopenable handle's life.
        self.pending.push_back((target.image().clone(), color));
        Ok(())
    }
    pub fn flush(&mut self, renderer: &mut impl Renderer) -> Result<Option<BlitCompletion>> {
        while let Some((image, color)) = self.pending.front() {
            renderer.clear(Clear {
                target: image,
                depth: None,
                rects: &[],
                color: Some(*color),
                z: None,
                stencil: None,
            })?;
            self.pending.pop_front();
        }
        Ok(renderer.blit_completion()?)
    }
}
