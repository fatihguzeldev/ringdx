//! Window and GDI handles stay at the process edge. Native drawing sees a
//! regular bitmap, replaced only after a successful Resize or BindDC.
use super::*;
use crate::{
    direct3d11::abi::{DxgiDc, surface::dc_damage},
    graphics::{Image, Rect},
};

#[derive(Clone, Copy)]
pub(super) enum Binding {
    Offscreen,
    Window {
        handle: u64,
        options: u32,
    },
    Dc {
        handle: u64,
        rect: [u32; 4],
        alpha: AlphaMode,
    },
}
pub(super) struct Lease {
    dc: Box<dyn DxgiDc>,
    pixels: Vec<u8>,
    discard: bool,
}
pub(in super::super) struct Output(Binding, Bitmap);

fn hidden(host: &impl Host, renderer: &impl Renderer, handle: u64) -> bool {
    host.window_extent(handle)
        .ok()
        .is_none_or(|size| size.contains(&0))
        || renderer
            .output_hidden(handle, 0)
            .is_some_and(|event| event.is_complete())
}

impl Process {
    pub(in super::super) fn create_output_target(
        &mut self,
        host: &mut impl Host,
        renderer: &impl Renderer,
        factory: &Rc<Canvas>,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<u64> {
        let Canvas::Drawing(f, profile) = factory.as_ref() else {
            return Err(NO_INTERFACE);
        };
        let out = a[if slot == 14 { 2 } else { 1 }];
        memory::validate_output(host, out, memory::pointer_bytes(host))?;
        let [kind, fmt, mode, x, y, usage, level] = words(host, a[0])?;
        if kind > 2 || usage & !3 != 0 || !matches!(level, 0 | 0x9100 | 0xa000) {
            return Err(Error::INVALID_ARGUMENT);
        }
        let gdi = usage & 2 != 0;
        if gdi && !host.dxgi_gdi_available() {
            return Err(d2::Error::UNSUPPORTED.into());
        }
        let alpha = if mode == 0 {
            AlphaMode::Ignore
        } else {
            alpha(mode)?
        };
        if !matches!(fmt, 0 | 87)
            || alpha == AlphaMode::Straight
            || slot == 16 && (fmt != 87 || mode == 0)
        {
            return Err(d2::Error::UNSUPPORTED_PIXEL_FORMAT.into());
        }
        let dpi = dpi([x, y], f.desktop_dpi());
        if !d2::valid_dpi(dpi) {
            return Err(Error::INVALID_ARGUMENT);
        }
        let d3d = crate::direct3d11::Device::new(self.factory.enum_adapter(0)?, renderer);
        let device = f.create_device(d3d.dxgi_device(), renderer)?;
        let mut context = device.create_device_context();
        context.set_dpi(dpi);
        let (output, interface) = if slot == 14 {
            let handle = memory::pointer(host, a[1])?;
            if handle == 0 {
                return Err(Error::INVALID_ARGUMENT);
            }
            host.window_extent(handle)?;
            let offset = a[1]
                .checked_add(memory::pointer_bytes(host) as u64)
                .ok_or(POINTER)?;
            let [w, h, options] = words(host, offset)?;
            if options & !3 != 0 {
                return Err(Error::INVALID_ARGUMENT);
            }
            let bitmap = device.create_bitmap([w, h], PixelFormat::Argb8888, alpha, dpi, None)?;
            context.set_target(Some(&bitmap));
            (Binding::Window { handle, options }, I::D2dHwndRenderTarget)
        } else {
            if host.dwrite_gdi().is_none() {
                return Err(d2::Error::UNSUPPORTED.into());
            }
            (
                Binding::Dc {
                    handle: 0,
                    rect: [0; 4],
                    alpha,
                },
                I::D2dDCRenderTarget,
            )
        };
        let device = Rc::new(Canvas::DrawingDevice {
            profile: profile.clone(),
            device,
            d3d,
            factory: factory.clone(),
        });
        let target = Target {
            device,
            context,
            view: None,
            text_params: None,
            output,
            gdi,
            dc: None,
        };
        self.canvas_output(
            host,
            out,
            Canvas::Target(Box::new(RefCell::new(target)), interface),
        )
    }
}

impl Target {
    pub(in super::super) fn output_call(
        &mut self,
        host: &mut impl Host,
        renderer: &impl Renderer,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<u64> {
        match self.output {
            Binding::Window { handle, .. } if slot == 57 => {
                return Ok(hidden(host, renderer, handle).into());
            }
            Binding::Window { handle, .. } if slot == 59 => return Ok(handle),
            _ => {}
        }
        if self.dc.is_some() || self.context.is_drawing() {
            return Err(d2::Error::WRONG_STATE.into());
        }
        let device = self.context.device();
        let dpi = self.context.dpi();
        let bitmap = match self.output {
            Binding::Window { .. } => {
                let size = words(host, a[0])?;
                let previous = self.context.target().ok_or(d2::Error::INVALID_TARGET)?;
                device.create_bitmap(
                    size,
                    PixelFormat::Argb8888,
                    previous.alpha_mode(),
                    dpi,
                    None,
                )?
            }
            Binding::Dc { alpha, .. } => {
                let handle = a[0];
                let rect = words(host, a[1])?;
                let [l, t, r, b] = rect;
                if handle == 0 || l >= r || t >= b {
                    return Err(Error::INVALID_ARGUMENT);
                }
                let mut dib = host
                    .dwrite_gdi()
                    .ok_or(d2::Error::UNSUPPORTED)?
                    .bitmap_from_dc(handle)?;
                let [w, h] = dib.size();
                if r > w as u32 || b > h as u32 {
                    return Err(Error::INVALID_ARGUMENT);
                }
                let bitmap = device.create_bitmap(
                    [r - l, b - t],
                    PixelFormat::Argb8888,
                    alpha,
                    dpi,
                    None,
                )?;
                let pitch = bitmap.image().pitch() as usize;
                bitmap
                    .image()
                    .try_write(|dst| {
                        dib.visit_rows(rect, |y, row| {
                            dst[y * pitch..][..row.len()].copy_from_slice(row)
                        })
                    })
                    .map_err(d2::Error::from)??;
                self.output = Binding::Dc {
                    handle,
                    rect,
                    alpha,
                };
                bitmap
            }
            _ => return Err(NO_INTERFACE),
        };
        self.context.set_target(Some(&bitmap));
        Ok(0)
    }
    pub(in super::super) fn output(&self) -> Result<Output> {
        Ok(Output(
            self.output,
            self.context.target().ok_or(d2::Error::WRONG_STATE)?,
        ))
    }
}

impl Output {
    pub(in super::super) async fn present(
        self,
        host: &mut impl Host,
        renderer: &mut impl Renderer,
    ) -> Result<u64> {
        let Self(binding, bitmap) = self;
        match binding {
            Binding::Window { handle, options } if !hidden(host, renderer, handle) => {
                let wait = renderer
                    .with_present_window(handle, 0, |r| {
                        r.present_display_image(bitmap.image(), 0, None)?;
                        if options & 2 == 0 {
                            r.next_display_refresh(1)
                        } else {
                            Ok(None)
                        }
                    })
                    .map_err(d2::Error::from)?;
                if let Some(event) = wait {
                    bitmap
                        .device()
                        .dxgi_device()
                        .loss()
                        .while_live(event.wait())
                        .await
                        .map_err(d2::Error::from)?;
                }
            }
            Binding::Dc { handle, rect, .. } => {
                let pixels = bitmap.read_pixels(renderer).await?;
                let pitch = bitmap.image().pitch() as usize;
                host.dwrite_gdi()
                    .ok_or(d2::Error::UNSUPPORTED)?
                    .bitmap_from_dc(handle)?
                    .visit_rows(rect, |y, row| {
                        row.copy_from_slice(&pixels[y * pitch..][..row.len()])
                    })?;
            }
            _ => {}
        }
        Ok(0)
    }
}

impl Canvas {
    fn interop_target(&self) -> Result<&RefCell<Target>> {
        match self {
            Self::Target(t, _) | Self::BitmapTarget(t) => Ok(t),
            _ => Err(NO_INTERFACE),
        }
    }
    pub(in super::super::super) fn gdi_compatible(&self) -> bool {
        self.interop_target()
            .is_ok_and(|t| t.try_borrow().is_ok_and(|t| t.gdi))
    }
    pub(in super::super::super) async fn interop(
        &self,
        host: &mut impl Host,
        renderer: &mut impl Renderer,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<u64> {
        let state = self.interop_target()?;
        a.count(if slot == 3 { 2 } else { 1 })?;
        if slot == 4 {
            let mut t = state.try_borrow_mut().map_err(|_| Error::INVALID_CALL)?;
            let bitmap = t.context.target().ok_or(d2::Error::WRONG_STATE)?;
            let image = bitmap.image();
            let hint = if a[0] == 0 {
                image.bounds()
            } else {
                let [left, top, right, bottom] = words(host, a[0])?;
                if right > image.width() || bottom > image.height() || left > right || top > bottom
                {
                    return Err(Error::INVALID_ARGUMENT);
                }
                Rect {
                    left,
                    top,
                    right,
                    bottom,
                }
            };
            let lease = t.dc.take().ok_or(d2::Error::WRONG_STATE)?;
            drop(t);
            return lease.release(image, hint);
        }
        memory::validate_output(host, a[1], memory::pointer_bytes(host))?;
        let discard = match a.u32(0) {
            0 => false,
            1 => true,
            _ => return Err(Error::INVALID_ARGUMENT),
        };
        let bitmap = {
            let mut t = state.try_borrow_mut().map_err(|_| Error::INVALID_CALL)?;
            if !t.gdi || t.dc.is_some() || !t.context.is_drawing() {
                return Err(d2::Error::WRONG_STATE.into());
            }
            t.context.flush(renderer).map_err(|e| e.error)?;
            t.context.target().ok_or(d2::Error::WRONG_STATE)?
        };
        let image = bitmap.image();
        let pixels = if discard {
            let len = (image.height() as usize)
                .checked_mul(image.pitch() as usize)
                .ok_or(Error::OUT_OF_MEMORY)?;
            let mut pixels = Vec::new();
            pixels
                .try_reserve_exact(len)
                .map_err(|_| Error::OUT_OF_MEMORY)?;
            pixels.resize(len, 0);
            pixels
        } else {
            bitmap.device().synchronize(renderer, image).await?;
            image.try_read(<[u8]>::to_vec).map_err(d2::Error::from)?
        };
        let dc = host.open_dxgi_dc(
            &pixels,
            bitmap.pixel_size(),
            image.pitch(),
            bitmap.pixel_format(),
            discard,
        )?;
        let mut t = state.try_borrow_mut().map_err(|_| Error::INVALID_CALL)?;
        if t.dc.is_some()
            || !t.context.is_drawing()
            || t.context
                .target()
                .is_none_or(|b| b.storage_id() != bitmap.storage_id())
        {
            return Err(d2::Error::WRONG_STATE.into());
        }
        memory::bytes(
            host,
            a[1],
            &dc.handle().to_le_bytes()[..memory::pointer_bytes(host)],
        )?;
        t.dc = Some(Lease {
            dc,
            pixels,
            discard,
        });
        Ok(0)
    }
}
impl Lease {
    fn release(mut self, image: &Image, hint: Rect) -> Result<u64> {
        let tracked = self.dc.close(&mut self.pixels)?;
        if self.discard {
            image.replace_bytes(&self.pixels).map_err(d2::Error::from)?;
        } else {
            let hint = (hint.left < hint.right && hint.top < hint.bottom).then_some(hint);
            if let Some(area) = dc_damage(image.bounds(), tracked, hint)? {
                image
                    .write_region(area, |dst| {
                        let len = (area.right - area.left) as usize * 4;
                        for y in area.top..area.bottom {
                            let offset =
                                y as usize * image.pitch() as usize + area.left as usize * 4;
                            dst[offset..offset + len]
                                .copy_from_slice(&self.pixels[offset..offset + len]);
                        }
                    })
                    .map_err(d2::Error::from)?;
            }
        }
        Ok(0)
    }
}

#[test]
fn untracked_window_dc_keeps_writes_outside_an_explicit_hint() {
    struct Untracked;
    impl DxgiDc for Untracked {
        fn handle(&self) -> u64 {
            1
        }
        fn close(self: Box<Self>, pixels: &mut [u8]) -> Result<Option<Rect>> {
            pixels[4..8].fill(42);
            Ok(None)
        }
    }
    let image = Image::new(2, 1, PixelFormat::Argb8888).unwrap();
    image.try_write(|pixels| pixels.fill(7)).unwrap();
    let dc = Lease {
        dc: Box::new(Untracked),
        pixels: image.try_read(<[u8]>::to_vec).unwrap(),
        discard: false,
    };
    dc.release(
        &image,
        Rect {
            left: 0,
            top: 0,
            right: 1,
            bottom: 1,
        },
    )
    .unwrap();
    image
        .try_read(|pixels| assert_eq!(&pixels[..8], &[7, 7, 7, 7, 42, 42, 42, 42]))
        .unwrap();
}
