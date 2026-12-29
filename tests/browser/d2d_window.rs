// This host has a bottom-up 4x4 DIB with a padding word on every row.
// Keep GDI services local to this window and exercise the real WebGPU target.
const D2D_WINDOW: u64 = 0x721;
impl ringdx::directwrite::GdiHost for FeatureLevelGuest {
    fn bitmap_from_dc(
        &mut self,
        dc: u64,
    ) -> ringdx::directwrite::Result<ringdx::directwrite::BitmapRenderTarget<'_>> {
        if dc != 18 {
            return Err(ringdx::directwrite::Error::INVALID_ARGUMENT);
        }
        ringdx::directwrite::BitmapRenderTarget::new(&mut self.memory[768..848], [4, 4], 20, true)
    }
}

struct DcWrite {
    copy: bool,
}
impl ringdx::direct3d11::abi::DxgiDc for DcWrite {
    fn handle(&self) -> u64 {
        117
    }
    fn close(self: Box<Self>, pixels: &mut [u8]) -> ringdx::direct3d11::Result<Option<Rect>> {
        if !self.copy {
            for p in pixels.chunks_exact_mut(4) {
                p.copy_from_slice(&[0, 255, 0, 255]);
            }
        }
        pixels[..4].copy_from_slice(&[255, 0, 0, 255]);
        Ok(Some(Rect {
            left: 0,
            top: 0,
            right: 1,
            bottom: 1,
        }))
    }
}

#[wasm_bindgen]
impl Probe {
    pub async fn verify_d2d_window(
        &mut self,
        canvas: web_sys::HtmlCanvasElement,
        capture: &js_sys::Function,
    ) -> Result<(), JsValue> {
        use ringdx::graphics::PointerWidth::*;
        let r = &mut self.renderer;
        r.register_present_window(D2D_WINDOW, canvas).map_err(js)?;
        let result = async {
            for width in [Bits32, Bits64] {
                let mut h = FeatureLevelGuest {
                    width,
                    memory: [0; 2048],
                    interfaces: vec![],
                    window: Some((D2D_WINDOW, [4, 4])),
                };
                verify_window_targets(r, &mut h, capture).await?;
            }
            Ok::<_, JsValue>(())
        }
        .await;
        r.unregister_present_window(D2D_WINDOW).map_err(js)?;
        result
    }
}
async fn verify_window_targets(
    r: &mut Renderer,
    h: &mut FeatureLevelGuest,
    capture: &js_sys::Function,
) -> Result<(), JsValue> {
    use ringdx::{
        direct3d11::abi::{Export, Interface, Process},
        dxgi::{AdapterDesc, Factory},
    };
    let mut p = Process::new(Factory::new(vec![AdapterDesc::new(7)]).map_err(js)?);
    h.memory[96..112].copy_from_slice(&Interface::D2dFactory.iid());
    let frame = h.export_frame(&[0, 96, 0, 64]);
    p.invoke_export(h, r, Export::D2D1CreateFactory, frame)
        .await
        .map_err(js)?;
    let factory = h.pointer(64).map_err(js)?;
    macro_rules! call {
        ($o:expr,$slot:expr,$args:expr) => {
            p.invoke(h, r, $o, $slot, $args)
                .await
                .map_err(|e| js(format!("D2D output slot {} at {}: {e:?}", $slot, line!())))?
        };
    }
    let n = h.pointer_bytes();
    h.words(192, &[0, 87, 3, 0, 0, 2, 0]);
    h.memory[224..224 + n].copy_from_slice(&D2D_WINDOW.to_le_bytes()[..n]);
    h.words(224 + n, &[4, 4, 3]);
    h.memory[256..272].copy_from_slice(&Interface::D2dGdiInteropRenderTarget.iid());
    h.words(288, &[1., 0., 0., 1.].map(f32::to_bits));
    h.words(304, &[0, 2]);
    h.words(312, &[2, 2]);
    h.words(320, &[1, 1, 3, 3]);
    call!(factory, 14, &[192, 224, 64]);
    let target = h.pointer(64).map_err(js)?;
    call!(target, 0, &[256, 64]);
    let gdi = h.pointer(64).map_err(js)?;
    if call!(target, 59, &[]) != D2D_WINDOW || p.invoke(h, r, target, 58, &[304]).await.is_ok() {
        return Err(js("window identity or invalid resize"));
    }
    call!(target, 54, &[64]);
    if h.memory[64..72] != bytemuck::cast_slice::<u32, u8>(&[4, 4])[..] {
        return Err(js("failed resize changed window size"));
    }
    call!(target, 48, &[]);
    call!(target, 47, &[288]);
    call!(gdi, 3, &[0, 64]);
    // IGNORE writes RGB only. The zero-initialized backing keeps its alpha byte.
    if h.memory[1024..1088] != [[0, 0, 255, 0]; 16].as_flattened()[..] {
        return Err(js(format!("D2D GetDC copy {:?}", &h.memory[1024..1088])));
    }
    if h.pointer(64).map_err(js)? != 117
        || p.invoke(h, r, gdi, 3, &[0, 64]).await.is_ok()
        || p.invoke(h, r, target, 58, &[312]).await.is_ok()
    {
        return Err(js("incompatible operation accepted during GetDC"));
    }
    call!(gdi, 4, &[0]);
    call!(target, 49, &[0, 0]);
    capture.call0(&JsValue::UNDEFINED)?;
    call!(target, 58, &[312]);
    call!(target, 54, &[64]);
    if h.memory[64..72] != bytemuck::cast_slice::<u32, u8>(&[2, 2])[..] {
        return Err(js("window resize did not commit"));
    }
    h.window = Some((D2D_WINDOW, [0, 0]));
    if call!(target, 57, &[]) != 1 {
        return Err(js("hidden window returned visible"));
    }
    h.window = Some((D2D_WINDOW, [4, 4]));

    call!(factory, 16, &[192, 64]);
    let dc = h.pointer(64).map_err(js)?;
    h.memory[768..848].fill(0x6b);
    call!(dc, 57, &[18, 320]);
    call!(dc, 0, &[256, 64]);
    let lease = h.pointer(64).map_err(js)?;
    call!(dc, 48, &[]);
    call!(lease, 3, &[1, 64]);
    call!(lease, 4, &[0]);
    call!(dc, 49, &[0, 0]);
    let mut expected = [0x6b; 80];
    expected[44..52].copy_from_slice(&[255, 0, 0, 255, 0, 255, 0, 255]);
    expected[24..32].copy_from_slice(&[0, 255, 0, 255, 0, 255, 0, 255]);
    if h.memory[768..848] != expected {
        return Err(js(format!("D2D DIB damage {:?}", &h.memory[768..848])));
    }
    p.retire(h);
    Ok(())
}
