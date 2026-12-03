use super::{Renderer, Resident, Result, attachment};
use crate::graphics::{
    BlitCompletion, Image, PixelFormat, PresentOutputRestriction, Rect, RenderError,
};
use std::{
    cell::Cell,
    rc::{Rc, Weak},
};

/// The part of a window lying on one authorized virtual monitor, in canvas pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WindowOutputSlice {
    pub monitor: u64,
    pub viewport: Rect,
}

#[derive(Clone)]
pub struct WindowSliceFrame {
    pub image: Image,
    pub protected_masked_out: bool,
    pub refresh_count: u32,
    pub present_time_ns: u64,
}

impl WindowSliceFrame {
    pub fn copied_bytes(&self) -> u64 {
        if self.protected_masked_out {
            0
        } else {
            u64::from(self.image.width()) * u64::from(self.image.height()) * 4
        }
    }
}

/// A broker's one-shot request for a sealed BGRA slice of the next displayed flip.
#[derive(Clone)]
pub struct PendingWindowSlice(Rc<SliceState>);

struct SliceState {
    image: Image,
    ready: BlitCompletion,
    result: Cell<Option<Result<(bool, u32, u64)>>>,
}

impl Drop for SliceState {
    fn drop(&mut self) {
        self.ready.complete();
    }
}

impl PendingWindowSlice {
    pub fn available(&self) -> BlitCompletion {
        self.0.ready.clone()
    }

    pub fn frame(&self) -> Option<Result<WindowSliceFrame>> {
        self.0.result.get().map(|result| {
            result.map(
                |(protected_masked_out, refresh_count, present_time_ns)| WindowSliceFrame {
                    image: self.0.image.clone(),
                    protected_masked_out,
                    refresh_count,
                    present_time_ns,
                },
            )
        })
    }
}

#[derive(Default)]
pub(super) struct WindowSlices {
    extent: [u32; 2],
    layout: Vec<WindowOutputSlice>,
    pending: Vec<SliceCopy>,
}

pub(super) struct SliceCopy {
    pub(super) target: WindowOutputSlice,
    resident: Rc<Resident>,
    ticket: Weak<SliceState>,
}

impl Drop for SliceCopy {
    fn drop(&mut self) {
        if let Some(ticket) = self.ticket.upgrade()
            && ticket.result.get().is_none()
        {
            ticket.result.set(Some(Err(RenderError::InvalidCall)));
            ticket.ready.complete();
        }
    }
}

impl SliceCopy {
    pub(super) fn live(&self) -> bool {
        self.ticket.strong_count() != 0
    }

    pub(super) fn encode(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        source: Option<&wgpu::Texture>,
    ) {
        let destination = &self.resident.gpu;
        if let Some(source) = source {
            let rect = self.target.viewport;
            let mut input = source.as_image_copy();
            input.origin.x = rect.left;
            input.origin.y = rect.top;
            encoder.copy_texture_to_texture(
                input,
                destination.texture.as_image_copy(),
                destination.texture.size(),
            );
        } else {
            let _ = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[Some(attachment(
                    &destination.view,
                    Some(wgpu::Color::BLACK),
                ))],
                ..Default::default()
            });
        }
    }

    pub(super) fn publish(self, masked: bool, timing: (u32, u64)) {
        let Some(ticket) = self.ticket.upgrade() else {
            return;
        };
        self.resident.revision.set(ticket.image.mark_gpu_write());
        ticket.result.set(Some(Ok((masked, timing.0, timing.1))));
        ticket.ready.complete();
    }
}

pub(super) enum VisibleRegion {
    Full,
    Slice(Rect),
    Hidden,
}

impl WindowSlices {
    pub(super) fn region(
        &self,
        extent: [u32; 2],
        restriction: Option<&PresentOutputRestriction>,
        standalone: Option<u64>,
    ) -> VisibleRegion {
        let Some(restriction) = restriction else {
            return VisibleRegion::Full;
        };
        let Some(monitor) = restriction.live_monitor() else {
            return VisibleRegion::Hidden;
        };
        if self.layout.is_empty() {
            return if Some(monitor) == standalone {
                VisibleRegion::Full
            } else {
                VisibleRegion::Hidden
            };
        }
        if self.extent != extent {
            return VisibleRegion::Hidden;
        }
        self.layout
            .iter()
            .find(|slice| slice.monitor == monitor)
            .map_or(VisibleRegion::Hidden, |slice| {
                let rect = slice.viewport;
                if rect.left == 0 && rect.top == 0 && [rect.right, rect.bottom] == extent {
                    VisibleRegion::Full
                } else {
                    VisibleRegion::Slice(rect)
                }
            })
    }

    pub(super) fn take_pending(&mut self, extent: [u32; 2]) -> (Vec<SliceCopy>, bool) {
        (std::mem::take(&mut self.pending), self.extent == extent)
    }
}

fn matches_extent(rect: Rect, extent: [u32; 2]) -> bool {
    rect.left < rect.right
        && rect.top < rect.bottom
        && rect.right <= extent[0]
        && rect.bottom <= extent[1]
}

fn overlaps(a: Rect, b: Rect) -> bool {
    a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom
}

impl Renderer {
    pub fn set_present_window_slices(
        &mut self,
        window: Option<u64>,
        layout: &[WindowOutputSlice],
    ) -> Result<()> {
        self.live()?;
        let canvas = self
            .outputs
            .canvas(window)
            .ok_or(RenderError::InvalidCall)?;
        let extent = canvas.target.extent();
        for (index, slice) in layout.iter().enumerate() {
            if slice.monitor == 0
                || !matches_extent(slice.viewport, extent)
                || layout[..index].iter().any(|prior| {
                    prior.monitor == slice.monitor || overlaps(prior.viewport, slice.viewport)
                })
            {
                return Err(RenderError::InvalidCall);
            }
        }
        let mut configured = Vec::new();
        configured
            .try_reserve_exact(layout.len())
            .map_err(|_| RenderError::OutOfMemory)?;
        configured.extend_from_slice(layout);
        let previous = canvas.target.slices.replace(WindowSlices {
            extent,
            layout: configured,
            pending: Vec::new(),
        });
        drop(previous);
        Ok(())
    }

    pub async fn request_present_window_slice(
        &mut self,
        window: Option<u64>,
        monitor: u64,
    ) -> Result<PendingWindowSlice> {
        self.live()?;
        let canvas = self
            .outputs
            .canvas(window)
            .ok_or(RenderError::InvalidCall)?;
        let target = canvas.target.clone();
        let slice = {
            let slices = target.slices.borrow();
            if target.extent() != slices.extent {
                return Err(RenderError::InvalidCall);
            }
            slices
                .layout
                .iter()
                .find(|slice| slice.monitor == monitor)
                .copied()
                .ok_or(RenderError::InvalidCall)?
        };
        let rect = slice.viewport;
        let image = Image::gpu_surface(
            rect.right - rect.left,
            rect.bottom - rect.top,
            PixelFormat::Argb8888,
        )
        .map_err(|_| RenderError::OutOfMemory)?;
        self.prepare_surface_images(std::slice::from_ref(&image))
            .await?;
        let resident = self.realize(&image, false)?;
        let mut slices = target.slices.borrow_mut();
        if target.extent() != slices.extent {
            return Err(RenderError::InvalidCall);
        }
        slices.pending.retain(SliceCopy::live);
        slices
            .pending
            .try_reserve(1)
            .map_err(|_| RenderError::OutOfMemory)?;
        let ticket = Rc::new(SliceState {
            image,
            ready: Default::default(),
            result: Cell::default(),
        });
        let weak = Rc::downgrade(&ticket);
        slices.pending.push(SliceCopy {
            target: slice,
            resident,
            ticket: weak.clone(),
        });
        let available = ticket.ready.clone();
        let loss = self.device_loss.clone();
        wasm_bindgen_futures::spawn_local(async move {
            if loss.while_live(available.wait()).await.is_err()
                && let Some(ticket) = weak.upgrade()
                && ticket.result.get().is_none()
            {
                ticket.result.set(Some(Err(RenderError::DeviceLost)));
                ticket.ready.complete();
            }
        });
        Ok(PendingWindowSlice(ticket))
    }
}
