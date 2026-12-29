use super::{Error, FlipOptions, Surface, WaitPolicy, surface::Record};
use crate::graphics::Image;
use std::{cell::Cell, rc::Weak};

#[derive(Clone, Copy, Default)]
struct FlipState {
    issued: u64,
    pending: bool,
    wait_for_display: bool,
    earliest: Option<u64>,
    last_displayed_blank: Option<u64>,
}
pub(super) struct FlipTimeline {
    root: Weak<Record>,
    state: Cell<FlipState>,
}
impl FlipTimeline {
    pub(super) fn new(root: Weak<Record>) -> Self {
        Self {
            root,
            state: Cell::default(),
        }
    }
    pub(super) fn invalidate(&self) {
        let previous = self.state.get();
        self.state.set(FlipState {
            issued: previous.issued,
            ..FlipState::default()
        });
    }
}

pub struct Presentation {
    pub image: Image,
    pub serial: u64,
    /// Earliest eligible display retrace; absent for NOVSYNC.
    pub earliest_blank: Option<u64>,
}
pub enum FlipAttempt {
    Submitted(Presentation),
    Waiting {
        previous_serial: u64,
        policy: WaitPolicy,
    },
}

impl Surface {
    pub(super) fn check_flip_access(&self) -> Result<(), Error> {
        if self.pending_flip().is_some() {
            return Err(Error::WasStillDrawing);
        }
        Ok(())
    }
    pub(super) fn pending_flip(&self) -> Option<u64> {
        let state = self.inner.flip_timeline.get()?.state.get();
        (state.pending && state.wait_for_display).then_some(state.issued)
    }
    /// The host reserves a submission token and supplies its actual last
    /// observed retrace number. No GPU wait or synthetic retrace runs here.
    pub fn flip_native(
        &self,
        target: Option<&Self>,
        flags: u32,
        serial: u64,
        observed_blank: u64,
    ) -> Result<FlipAttempt, Error> {
        let options = FlipOptions::decode(self.version(), flags)?;
        let index = self.flip_index(target)?;
        let timeline = self.inner.flip_timeline.get().ok_or(Error::NotFlippable)?;
        let previous = timeline.state.get();
        if serial <= previous.issued
            || previous
                .last_displayed_blank
                .is_some_and(|blank| observed_blank < blank)
        {
            return Err(Error::InvalidParams);
        }
        if previous.pending && previous.wait_for_display {
            return Ok(FlipAttempt::Waiting {
                previous_serial: previous.issued,
                policy: options.wait,
            });
        }
        let earliest = if options.no_vsync {
            None
        } else {
            // The first flip may land on the next retrace. Subsequent flips
            // additionally respect the interval measured from the actual last scanout.
            let next = observed_blank.checked_add(1).ok_or(Error::InvalidParams)?;
            let minimum = previous
                .last_displayed_blank
                .unwrap_or(observed_blank)
                .checked_add(u64::from(options.interval))
                .ok_or(Error::InvalidParams)?;
            Some(next.max(minimum))
        };
        let image = self.rotate_flip(index)?;
        timeline.state.set(FlipState {
            issued: serial,
            pending: true,
            wait_for_display: !options.no_vsync,
            earliest,
            ..previous
        });
        Ok(FlipAttempt::Submitted(Presentation {
            image,
            serial,
            earliest_blank: earliest,
        }))
    }
    /// Called only for a host-confirmed display completion. Loss or a newer
    /// NOVSYNC presentation makes callbacks for older reservations harmless.
    pub fn presentation_completed(&self, serial: u64, displayed_blank: u64) -> Result<bool, Error> {
        let timeline = self
            .inner
            .flip_timeline
            .get()
            .ok_or(Error::InvalidSurfaceType)?;
        let state = timeline.state.get();
        if !state.pending || serial != state.issued {
            return Ok(false);
        }
        if state.earliest.is_some_and(|b| displayed_blank < b)
            || state
                .last_displayed_blank
                .is_some_and(|b| displayed_blank < b)
        {
            return Err(Error::InvalidParams);
        }
        timeline.state.set(FlipState {
            pending: false,
            last_displayed_blank: Some(displayed_blank),
            ..state
        });
        Ok(true)
    }
    pub fn get_flip_status(&self, flags: u32) -> Result<(), Error> {
        let timeline = self
            .inner
            .flip_timeline
            .get()
            .ok_or(Error::InvalidSurfaceType)?;
        self.backing_image()?;
        match flags {
            1 => {
                let inner = timeline.root.upgrade().ok_or(Error::SurfaceLost)?;
                Surface::from_record(inner, self.version()).flip_index(None)?;
                self.check_flip_access()
            }
            2 if timeline.state.get().pending => Err(Error::WasStillDrawing),
            2 => Ok(()),
            _ => Err(Error::InvalidParams),
        }
    }
    pub fn get_blt_status(&self, flags: u32) -> Result<(), Error> {
        match flags {
            1 => {
                self.idle_image()?;
                return self.check_flip_access();
            }
            2 => {
                self.backing_image()?;
            }
            _ => return Err(Error::InvalidParams),
        }
        if self.blt_busy() {
            Err(Error::WasStillDrawing)
        } else {
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        directdraw::{Blit, CooperativeLevel, DirectDraw, LockAttempt, SurfaceDesc, Version},
        graphics::{BlitCompletion, Clear, Draw, PixelFormat, Rect, RenderError, Renderer},
    };
    fn factory() -> DirectDraw {
        let dd = DirectDraw::new(Version::V7);
        dd.set_cooperative_level(CooperativeLevel::Exclusive { window: 1 })
            .unwrap();
        dd
    }
    #[test]
    fn scanline_status_and_guest_waits_use_the_same_retrace() {
        let dd = DirectDraw::new(Version::V2);
        assert_eq!(dd.scan_line(0), Ok(0));
        let begin = dd.wait_for_vertical_blank(1, 0, 0).unwrap();
        assert_eq!(dd.scan_line(begin), Err(Error::VerticalBlank));
        assert!(dd.vertical_blank_status(begin));
        let next = begin + dd.wait_for_vertical_blank(4, 0, begin).unwrap();
        assert_eq!(dd.scan_line(next), Ok(0));
        assert_eq!(
            next,
            1_000_000_000u64.div_ceil(u64::from(dd.monitor_frequency()))
        );
        assert_eq!(
            dd.wait_for_vertical_blank(2, 42, 0),
            Err(Error::Unsupported)
        );
    }

    #[test]
    fn retraces_gate_a_chain_until_host_display_completion() {
        let dd = factory();
        let front = dd
            .create_surface(SurfaceDesc::flip_chain(2, 1, PixelFormat::Argb8888, 1))
            .unwrap();
        let back = front.back_buffer(0).unwrap();
        let expected = back.backing_image().unwrap().id();
        let FlipAttempt::Submitted(sub) = front.flip_native(None, 0x02000000, 11, 40).unwrap()
        else {
            panic!()
        };
        assert_eq!(
            (sub.serial, sub.earliest_blank, sub.image.id()),
            (11, Some(42), expected)
        );
        assert_eq!(front.get_flip_status(2), Err(Error::WasStillDrawing));
        assert!(matches!(
            back.lock_native(None, 0, 0),
            Ok(LockAttempt::Presentation {
                serial: 11,
                wait: WaitPolicy::Wait
            })
        ));
        assert!(matches!(
            front.flip_native(None, 0x20, 12, 41),
            Ok(FlipAttempt::Waiting {
                previous_serial: 11,
                policy: WaitPolicy::Poll
            })
        ));
        assert_eq!(dd.present_count(), 1);
        assert_eq!(
            back.presentation_completed(11, 41),
            Err(Error::InvalidParams)
        );
        assert_eq!(front.presentation_completed(11, 44), Ok(true));
        assert_eq!(back.get_flip_status(2), Ok(()));
        let FlipAttempt::Submitted(second) = front.flip_native(None, 0x03000000, 12, 44).unwrap()
        else {
            panic!()
        };
        assert_eq!(second.earliest_blank, Some(47));
        assert_eq!(front.presentation_completed(11, 49), Ok(false));
        front.presentation_completed(12, 47).unwrap();
        let FlipAttempt::Submitted(now) = front.flip_native(None, 8, 13, 47).unwrap() else {
            panic!()
        };
        assert_eq!(now.earliest_blank, None);
        assert!(back.read_image().is_ok());
        assert!(matches!(
            front.flip_native(None, 8, 14, 47),
            Ok(FlipAttempt::Submitted(_))
        ));
        dd.set_active(false);
        assert_eq!(front.presentation_completed(14, 49), Ok(false));
    }
    #[derive(Default)]
    struct Async {
        done: BlitCompletion,
        jobs: Vec<(u64, u64)>,
        sources: Vec<Image>,
    }
    impl Renderer for Async {
        fn draw(&mut self, _: Draw<'_>) -> Result<(), RenderError> {
            unreachable!()
        }
        fn clear(&mut self, _: Clear<'_>) -> Result<(), RenderError> {
            unreachable!()
        }
        fn copy_rect(
            &mut self,
            src: &Image,
            _: Rect,
            dst: &Image,
            _: u32,
            _: u32,
        ) -> Result<(), RenderError> {
            self.jobs.push((src.id(), dst.id()));
            self.sources.push(src.clone());
            dst.mark_gpu_write();
            Ok(())
        }
        fn blit_completion(&mut self) -> Result<Option<BlitCompletion>, RenderError> {
            Ok(Some(self.done.clone()))
        }
    }

    #[test]
    fn unsupported_surface_methods_leave_the_blit_queue_and_overlays_untouched() {
        use crate::directdraw::{PointerWidth, Rect as NativeRect};
        let dd = DirectDraw::new(Version::V1);
        dd.set_cooperative_level(CooperativeLevel::Exclusive { window: 1 })
            .unwrap();
        let desc = SurfaceDesc::offscreen(2, 2, PixelFormat::Argb8888);
        let src = dd.create_surface(desc).unwrap();
        let dst = dd.create_surface(desc).unwrap();
        let mut gpu = Async::default();
        let from = src.backing_image().unwrap();
        let to = dst.backing_image().unwrap();
        dst.blt_with_renderer(&mut gpu, None, Some(&src), None, Blit::default())
            .unwrap();
        assert_eq!(gpu.jobs, [(from.id(), to.id())]);
        let revision = to.revision();
        for pointers in [PointerWidth::Bits32, PointerWidth::Bits64] {
            // DDBLTBATCH contains three pointers, a DWORD and a final
            // pointer aligned to the guest pointer size. Its fields are opaque.
            let size = match pointers {
                PointerWidth::Bits32 => 20,
                PointerWidth::Bits64 => 40,
            };
            let batch = [0xad; 40];
            let check = |result: Result<(), Error>| {
                assert_eq!(result, Err(Error::Unsupported));
                assert_eq!(result.unwrap_err().hresult() as u32, 0x8000_4001);
                assert_eq!(gpu.jobs, [(from.id(), to.id())]);
                assert_eq!(dst.backing_image().unwrap().revision(), revision);
                assert_eq!(dst.get_blt_status(2), Err(Error::WasStillDrawing));
                assert_eq!(src.get_blt_status(2), Err(Error::WasStillDrawing));
                assert!(dd.inner.overlays.borrow().is_empty());
                assert_eq!(dd.present_count(), 0);
            };
            check(dst.blt_batch(Some(&batch[..size]), 1, 0));
            check(dst.add_overlay_dirty_rect(Some(NativeRect::new(0, 0, 1, 1))));
            check(dst.update_overlay_display(0));
        }
        gpu.done.complete();
        assert_eq!(dst.get_blt_status(2), Ok(()));
        assert_eq!(src.get_blt_status(2), Ok(()));
    }

    #[test]
    fn page_pins_balance_independently_of_a_pending_upload() {
        let dd = factory();
        let desc = SurfaceDesc::offscreen(2, 2, PixelFormat::Argb8888);
        let sys = dd
            .create_surface(SurfaceDesc {
                system_memory: true,
                ..desc
            })
            .unwrap()
            .query_interface(Version::V2);
        let video = dd.create_surface(desc).unwrap();
        for s in [&sys, &video] {
            assert_eq!(s.page_lock_native(1), Err(Error::InvalidParams));
            assert_eq!(s.page_unlock_native(1), Err(Error::InvalidParams));
        }
        assert_eq!(sys.page_unlock_native(0), Err(Error::NotPageLocked));
        video.page_unlock_native(0).unwrap();
        video.page_lock_native(0).unwrap();
        video.page_unlock_native(0).unwrap();
        sys.page_lock_native(0).unwrap();
        sys.page_lock_native(0).unwrap();
        let image = sys.backing_image().unwrap().downgrade();
        let mut gpu = Async::default();
        video
            .blt_with_renderer(&mut gpu, None, Some(&sys), None, Blit::default())
            .unwrap();
        assert_eq!(sys.get_blt_status(2), Err(Error::WasStillDrawing));
        sys.page_unlock_native(0).unwrap();
        assert_eq!(sys.page_unlock_native(2), Err(Error::InvalidParams));
        sys.page_unlock_native(0).unwrap();
        assert_eq!(sys.page_unlock_native(0), Err(Error::NotPageLocked));
        drop(sys);
        assert!(image.upgrade().is_some());
        assert_eq!(video.get_blt_status(2), Err(Error::WasStillDrawing));
        gpu.done.complete();
        gpu.sources.clear();
        assert!(image.upgrade().is_none());
        assert_eq!(video.get_blt_status(2), Ok(()));
        video.lose();
        assert_eq!(video.page_lock_native(0), Err(Error::SurfaceLost));
        assert_eq!(video.page_unlock_native(0), Err(Error::SurfaceLost));
    }

    #[test]
    fn blit_status_observes_the_actual_shared_backing_completion() {
        let dd = factory();
        let desc = SurfaceDesc::offscreen(2, 2, PixelFormat::Argb8888);
        let src = dd.create_surface(desc).unwrap();
        let dst = dd.create_surface(desc).unwrap();
        let alias = dd.duplicate_surface(&dst).unwrap();
        let mut gpu = Async::default();
        dst.blt_with_renderer(&mut gpu, None, Some(&src), None, Blit::default())
            .unwrap();
        assert_eq!(alias.get_blt_status(2), Err(Error::WasStillDrawing));
        assert_eq!(src.get_blt_status(2), Err(Error::WasStillDrawing));
        assert_eq!(alias.get_blt_status(1), Ok(()));
        gpu.done.complete();
        assert_eq!(src.get_blt_status(2), Ok(()));
        assert_eq!(alias.get_blt_status(2), Ok(()));
    }
}
