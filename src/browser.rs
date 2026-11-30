use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use js_sys::{Error, Function, Reflect};
use serde::Serialize;
use serde::de::DeserializeOwned;
use wasm_bindgen::JsCast;
use wasm_bindgen::closure::Closure;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::future_to_promise;

use crate::direct3d::{Direct3d, Direct3dRequest};
use crate::directdraw::{CallError, DirectDraw, DirectDrawRequest};
use crate::graphics::{Command, Graphics, PixelData, Texture};
use crate::webgpu::WebGpu;

const DEVICE_BUDGET: u64 = 512 * 1024 * 1024;
const INVALID_ARGUMENT: u32 = 0x8007_0057;
const SURFACE_LOST: u32 = 0x8876_01c2;
const GENERIC_FAILURE: u32 = 0x8000_4005;

/// One browser graphics device and the guest objects mapped onto it.
#[wasm_bindgen]
pub struct BrowserSession {
    inner: Rc<RefCell<BrowserState>>,
}

#[derive(Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
struct Statistics {
    submitted_batches: u64,
    uploads: u64,
    upload_bytes: u64,
    buffer_uploads: u64,
    buffer_upload_bytes: u64,
    program_pipeline_builds: u64,
    program_bind_group_builds: u64,
    program_render_passes: u64,
    blits: u64,
    draws: u64,
    clears: u64,
    presents: u64,
    readbacks: u64,
}

struct BrowserState {
    direct_draw: DirectDraw,
    direct3d: Direct3d,
    graphics: Graphics,
    backend: WebGpu,
    completed: Arc<AtomicU64>,
    statistics: Statistics,
    faulted: bool,
    frame_scheduled: bool,
}

#[wasm_bindgen]
impl BrowserSession {
    /// Start the device before making any synchronous guest graphics calls.
    pub async fn create(canvas: JsValue) -> Result<BrowserSession, JsValue> {
        let backend = WebGpu::new(canvas).await?;
        let max_extent = backend.max_extent();
        let graphics = Graphics::with_limits(max_extent, DEVICE_BUDGET);
        Ok(Self {
            inner: Rc::new(RefCell::new(BrowserState {
                direct_draw: DirectDraw::new(max_extent),
                direct3d: Direct3d::default(),
                graphics,
                backend,
                completed: Arc::new(AtomicU64::new(0)),
                statistics: Statistics::default(),
                faulted: false,
                frame_scheduled: false,
            })),
        })
    }

    /// Dispatch a normalized DirectDraw request. A mapping may return a promise.
    #[wasm_bindgen(js_name = dispatchDirectDraw)]
    pub fn dispatch_direct_draw(&self, input: JsValue) -> Result<JsValue, JsValue> {
        let request = parse::<DirectDrawRequest>(input)?;
        let retry = matches!(
            &request,
            DirectDrawRequest::Lock { .. } | DirectDrawRequest::GetDc { .. }
        )
        .then(|| request.clone());
        let result = self.inner.borrow_mut().dispatch_draw(request)?;
        match result {
            Ok(output) => {
                schedule_presentation(&self.inner);
                Ok(output)
            }
            Err(texture) => {
                let retry =
                    retry.ok_or_else(|| failure(GENERIC_FAILURE, "missing readback request"))?;
                let inner = Rc::clone(&self.inner);
                Ok(future_to_promise(async move {
                    let mut pending = texture;
                    loop {
                        let (pixels, revision) = read_pixels(&inner, &pending).await?;
                        inner
                            .borrow_mut()
                            .graphics
                            .install_readback(&pending, revision, pixels)
                            .map_err(|error| failure(GENERIC_FAILURE, &error.to_string()))?;
                        let result = inner.borrow_mut().dispatch_draw(retry.clone())?;
                        match result {
                            Ok(output) => {
                                schedule_presentation(&inner);
                                return Ok(output);
                            }
                            Err(texture) => pending = texture,
                        }
                    }
                })
                .into())
            }
        }
    }

    /// Dispatch a normalized Direct3D immediate-mode request.
    #[wasm_bindgen(js_name = dispatchDirect3d)]
    pub fn dispatch_direct3d(&self, input: JsValue) -> Result<JsValue, JsValue> {
        let request = parse::<Direct3dRequest>(input)?;
        let mut state = self.inner.borrow_mut();
        state.ready()?;
        let BrowserState {
            direct_draw,
            direct3d,
            graphics,
            ..
        } = &mut *state;
        let sequence = graphics.sequence();
        let result = direct3d
            .call(request, graphics, direct_draw)
            .map_err(|error| failure(error.0, &error.to_string()))?;
        for command in graphics.commands_since(sequence) {
            match command {
                Command::Draw(draw) => direct_draw.mark_primary_texture(&draw.target),
                Command::Clear(clear) if clear.color.is_some() => {
                    if let Some(target) = &clear.target {
                        direct_draw.mark_primary_texture(target);
                    }
                }
                _ => {}
            }
        }
        drop(state);
        schedule_presentation(&self.inner);
        serialize(&result)
    }

    /// Submit accumulated rendering work without waiting for the GPU.
    pub fn flush(&self) -> Result<(), JsValue> {
        self.inner.borrow_mut().flush()
    }

    pub fn stats(&self) -> Result<JsValue, JsValue> {
        let state = self.inner.borrow();
        let mut statistics = state.statistics.clone();
        (
            statistics.program_pipeline_builds,
            statistics.program_bind_group_builds,
        ) = state.backend.program_builds();
        statistics.program_render_passes = state.backend.program_render_passes();
        serialize(&statistics)
    }

    /// Explicit diagnostic readback. Normal drawing and presentation stay on the GPU.
    #[wasm_bindgen(js_name = readbackSurface)]
    pub async fn readback_surface(&self, handle: u64) -> Result<JsValue, JsValue> {
        let texture = self
            .inner
            .borrow()
            .direct_draw
            .surface_for_draw(crate::directdraw::Handle(handle))
            .map_err(|error| failure(error.hresult(), &error.to_string()))?
            .texture;
        let (pixels, _) = read_pixels(&self.inner, &texture).await?;
        serialize(&pixels)
    }
}

impl BrowserState {
    fn ready(&mut self) -> Result<(), JsValue> {
        self.graphics
            .complete_through(self.completed.load(Ordering::Acquire));
        if self.faulted || self.backend.is_lost() {
            return Err(failure(SURFACE_LOST, "graphics device is lost"));
        }
        Ok(())
    }

    fn dispatch_draw(
        &mut self,
        request: DirectDrawRequest,
    ) -> Result<Result<JsValue, Texture>, JsValue> {
        self.ready()?;
        if matches!(
            &request,
            DirectDrawRequest::Present { .. }
                | DirectDrawRequest::Flip { .. }
                | DirectDrawRequest::FlipToGdiSurface { .. }
        ) && !self.backend.can_present()
        {
            let error = crate::directdraw::Error::InvalidRect;
            return Err(failure(
                error.hresult(),
                "canvas exceeds graphics device limits",
            ));
        }
        let result = self.direct_draw.call(&mut self.graphics, request);
        match result {
            Ok(output) => {
                if self.graphics.pending_present() {
                    self.flush()?;
                }
                Ok(Ok(serialize(&output)?))
            }
            Err(CallError::DirectDraw(error)) => {
                if error == crate::directdraw::Error::WasStillDrawing {
                    self.flush()?;
                }
                Err(failure(error.hresult(), &error.to_string()))
            }
            Err(CallError::NeedsReadback(texture)) => Ok(Err(texture)),
        }
    }

    fn flush(&mut self) -> Result<(), JsValue> {
        self.ready()?;
        if !self.graphics.has_commands() {
            return Ok(());
        }
        let sequence = self.graphics.sequence();
        let commands = self.graphics.take_commands();
        for command in &commands {
            match command {
                Command::Upload { pixels, .. } => {
                    self.statistics.uploads += 1;
                    self.statistics.upload_bytes += pixels.bytes.len() as u64;
                }
                Command::UploadBuffer { bytes, .. } => {
                    self.statistics.buffer_uploads += 1;
                    self.statistics.buffer_upload_bytes += bytes.len() as u64;
                }
                Command::Fence => {}
                Command::Blit(_) | Command::Scale(_) => self.statistics.blits += 1,
                Command::Draw(_) | Command::ProgramDraw(_) => self.statistics.draws += 1,
                Command::Clear(_) => self.statistics.clears += 1,
                Command::Preload(_) | Command::EvictManaged => {}
                Command::Present(_) => self.statistics.presents += 1,
            }
        }
        if let Err(error) = self.backend.submit(commands) {
            self.faulted = true;
            return Err(error);
        }
        self.statistics.submitted_batches += 1;
        let completed = Arc::clone(&self.completed);
        self.backend.on_completed(move || {
            completed.fetch_max(sequence, Ordering::Release);
        });
        Ok(())
    }
}

fn schedule_presentation(inner: &Rc<RefCell<BrowserState>>) {
    {
        let mut state = inner.borrow_mut();
        if state.frame_scheduled || !state.direct_draw.has_pending_presentation() {
            return;
        }
        state.frame_scheduled = true;
    }
    let weak = Rc::downgrade(inner);
    let callback = Closure::once_into_js(move || {
        let Some(inner) = weak.upgrade() else { return };
        let did_present = {
            let mut state = inner.borrow_mut();
            state.frame_scheduled = false;
            if !state.backend.can_present() || state.ready().is_err() {
                return;
            }
            let BrowserState {
                direct_draw,
                graphics,
                ..
            } = &mut *state;
            let ready = direct_draw.present_pending(graphics).unwrap_or(false);
            ready && state.flush().is_ok()
        };
        if did_present {
            schedule_presentation(&inner);
        }
    });
    let global = js_sys::global();
    for name in ["requestAnimationFrame", "queueMicrotask"] {
        if let Ok(method) = Reflect::get(&global, &JsValue::from(name))
            && let Some(method) = method.dyn_ref::<Function>()
            && method.call1(&global, &callback).is_ok()
        {
            return;
        }
    }
    let _ = callback.unchecked_ref::<Function>().call0(&global);
}

async fn read_pixels(
    inner: &Rc<RefCell<BrowserState>>,
    texture: &Texture,
) -> Result<(PixelData, u64), JsValue> {
    let (readback, revision) = {
        let mut state = inner.borrow_mut();
        state.flush()?;
        let revision = state.graphics.texture_revision(texture);
        let readback = state.backend.begin_readback(texture)?;
        state.statistics.readbacks += 1;
        (readback, revision)
    };
    Ok((readback.await?, revision))
}

fn parse<T: DeserializeOwned>(value: JsValue) -> Result<T, JsValue> {
    serde_wasm_bindgen::from_value(value)
        .map_err(|error| failure(INVALID_ARGUMENT, &error.to_string()))
}

fn serialize<T: Serialize>(value: &T) -> Result<JsValue, JsValue> {
    value
        .serialize(
            &serde_wasm_bindgen::Serializer::new()
                .serialize_large_number_types_as_bigints(true)
                .serialize_maps_as_objects(true),
        )
        .map_err(|error| failure(GENERIC_FAILURE, &error.to_string()))
}

fn failure(hresult: u32, message: &str) -> JsValue {
    let error = Error::new(message);
    let name = JsValue::from("hresult");
    let value = JsValue::from(hresult);
    let _ = Reflect::set(&error, &name, &value);
    error.into()
}
