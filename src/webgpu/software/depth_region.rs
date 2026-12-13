//! Each dispatch spans the intersection of two physical slabs. Reading and
//! masking the destination preserves the other aspect even when both share D24S8.
mod linear;
use super::{
    PackedSurface, Renderer, Result, depth_words, encode, kernel, native_depth,
    tiled_attachment::AttachmentTransfers, uniform,
};
use crate::graphics::{
    Image, PixelFormat, Rect, RenderError,
    modern::{Predicate, ResolveMode, ResolveRegion, TextureAspect},
};
use std::rc::Rc;

fn plane(format: PixelFormat, aspect: TextureAspect) -> Result<[u32; 4]> {
    Ok(match (format, aspect) {
        (PixelFormat::Z16, TextureAspect::Depth) => [0, 0xffff, 0, 0],
        (PixelFormat::Z24S8, TextureAspect::Depth) => [0, 0x00ff_ffff, 0, 0],
        (PixelFormat::Z24S8, TextureAspect::Stencil) => [0, 0xff, 24, 0],
        (PixelFormat::Z32FloatS8, TextureAspect::Stencil) => [1, 0xff, 0, 0],
        (PixelFormat::Z32Float | PixelFormat::Z32FloatS8, TextureAspect::Depth) => {
            [0, u32::MAX, 0, 1]
        }
        _ => return Err(RenderError::InvalidCall),
    })
}

struct Surface<'a> {
    native: Option<native_depth::Depth<'a>>,
    packed: Rc<PackedSurface>,
    transfers: AttachmentTransfers<'a>,
}

impl<'a> Surface<'a> {
    fn prepare(
        renderer: &mut Renderer,
        image: &'a Image,
        bounds: Rect,
        write: bool,
    ) -> Result<Self> {
        let mut transfers = AttachmentTransfers::new(bounds);
        let mut native = None;
        let packed = if image.tiled_resource().is_some() {
            let words = renderer.tiled_packed_surface(image, bounds)?;
            transfers.add(image, &words, write);
            words
        } else if renderer.uses_packed_samples(image) {
            renderer.packed_surface(image)?
        } else {
            let bridge = renderer.software_native_depth(image)?;
            let words = bridge.packed.clone();
            native = Some(bridge);
            words
        };
        Ok(Self {
            native,
            packed,
            transfers,
        })
    }

    fn read(&mut self, renderer: &mut Renderer, encoder: &mut wgpu::CommandEncoder) -> Result<()> {
        if let Some(bridge) = &self.native {
            bridge.read(
                &mut renderer.software.native_depth,
                &renderer.device,
                encoder,
            );
        }
        self.transfers.gather(renderer, encoder)
    }
    fn write(
        mut self,
        renderer: &mut Renderer,
        mut encoder: wgpu::CommandEncoder,
        dest: &Image,
        aspect: TextureAspect,
        predicate: Option<&Predicate>,
    ) -> Result<()> {
        if let Some(native) = &self.native {
            native.write(
                &mut renderer.software.native_depth,
                &renderer.device,
                &mut encoder,
                aspect == TextureAspect::Depth,
                aspect == TextureAspect::Stencil,
            );
        }
        self.transfers.scatter(renderer, &mut encoder, predicate)?;
        renderer.queue.submit([encoder.finish()]);
        self.transfers.publish(renderer);
        if self.native.is_some() {
            renderer.mark(dest);
        } else {
            dest.mark_gpu_write();
        }
        Ok(())
    }
}

impl Renderer {
    pub(in crate::webgpu) fn resolve_depth_region(
        &mut self,
        request: ResolveRegion<'_>,
        predicate: Option<&Predicate>,
    ) -> Result<()> {
        let [width, height] = request.extent().ok_or(RenderError::InvalidCall)?;
        let ResolveRegion {
            source,
            dest,
            region,
            origin: [x, y],
            mode,
            aspect,
        } = request;
        if source.id() == dest.id() {
            return Ok(());
        }
        let format = source.format();
        let plane = plane(format, aspect)?;
        let mode = match mode {
            ResolveMode::Decompress => 0,
            ResolveMode::Min => 1,
            ResolveMode::Max => 2,
            ResolveMode::Average => 3,
        };
        let bounds = Rect {
            left: x,
            top: y,
            right: x + width,
            bottom: y + height,
        };
        self.flush()?;
        let mut from = Surface::prepare(self, source, region, false)?;
        let mut to = Surface::prepare(self, dest, bounds, true)?;
        let mut encoder = self.device.create_command_encoder(&Default::default());
        from.read(self, &mut encoder)?;
        // Native writes touch one whole aspect. Sparse scatter writes every
        // aspect within the selected rectangle.
        if predicate.is_some()
            || bounds != dest.bounds()
            || dest.tiled_resource().is_some() && format.has_stencil()
        {
            to.read(self, &mut encoder)?;
        }
        let pipeline = self
            .software
            .depth_region
            .get_or_insert_with(|| {
                kernel(
                    &self.device,
                    "Direct3D depth/stencil resolve",
                    include_str!("depth_region.wgsl"),
                    "depth_region",
                )
            })
            .clone();
        let mut row = 0;
        while row < height {
            let src = from.packed.slab_at(region.top + row);
            let dst = to.packed.slab_at(y + row);
            let top = region.top + row - src.first_row;
            let start = y + row - dst.first_row;
            let rows = (height - row).min(src.rows - top).min(dst.rows - start);
            let params = uniform(
                &self.device,
                &[
                    region.left,
                    top,
                    source.width(),
                    source.sample_count(),
                    x,
                    start,
                    dest.width(),
                    dest.sample_count(),
                    width,
                    rows,
                    mode,
                    depth_words(format),
                    plane[0],
                    plane[1],
                    plane[2],
                    plane[3],
                ],
            );
            let groups = [width.div_ceil(8), rows.div_ceil(8)];
            let guarded = self.guard_software_dispatch(predicate, groups)?;
            encode(
                &mut encoder,
                &self.device,
                &pipeline,
                &[&src.words, &dst.words, &params],
                groups,
                guarded.as_ref(),
            );
            row += rows;
        }
        to.write(self, encoder, dest, aspect, predicate)
    }
}
