use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Poll, Waker};

use js_sys::{Error, Function, Promise, Reflect};
use serde::Serialize;
use serde::de::DeserializeOwned;
use wasm_bindgen::JsCast;
use wasm_bindgen::closure::Closure;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::{JsFuture, future_to_promise};

use crate::direct3d::programmed::{
    D3d9ExRequest, D3d9ExResponse, Error as DeviceError, Handle as DeviceHandle,
    Request as DeviceRequest, Response as DeviceResponse, Session as DeviceSession,
};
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
    queued_presents: u64,
    readbacks: u64,
    readback_bytes: u64,
    resolve_bytes: u64,
    live_resource_bytes: u64,
}

struct BrowserState {
    direct_draw: DirectDraw,
    direct3d: Direct3d,
    programmed: DeviceSession,
    graphics: Graphics,
    backend: WebGpu,
    completed: Arc<AtomicU64>,
    statistics: Statistics,
    faulted: bool,
    frame_scheduled: bool,
    defer_present: bool,
}

enum DevicePause {
    Readback(Texture),
    Complete(u64),
    VBlank { milliseconds: u32, result: JsValue },
}

#[derive(Default)]
struct Completion {
    ready: bool,
    waker: Option<Waker>,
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
                programmed: DeviceSession::with_query_capabilities(
                    backend.occlusion_color_targets(),
                    backend.timestamp_frequency(),
                ),
                graphics,
                backend,
                completed: Arc::new(AtomicU64::new(0)),
                statistics: Statistics::default(),
                faulted: false,
                frame_scheduled: false,
                defer_present: false,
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

    /// Dispatch the standalone Direct3D 8, 9 and 9Ex device protocol.
    #[wasm_bindgen(js_name = dispatchDirect3dDevice)]
    pub fn dispatch_direct3d_device(
        &self,
        input: JsValue,
        caller_thread: Option<u32>,
    ) -> Result<JsValue, JsValue> {
        let request = parse::<DeviceRequest>(input)?;
        let caller_thread = caller_thread.unwrap_or_default();
        let immediate = request.forces_immediate_present();
        let retry = request.can_suspend().then(|| request.clone());
        let result = self
            .inner
            .borrow_mut()
            .dispatch_device(request, caller_thread)?;
        if immediate {
            schedule_presentation(&self.inner);
        }
        match result {
            Ok(value) => Ok(value),
            Err(DevicePause::VBlank {
                milliseconds,
                result,
            }) => Ok(future_to_promise(async move {
                JsFuture::from(timer(milliseconds)?).await?;
                Ok(result)
            })
            .into()),
            Err(mut pause) => {
                let request =
                    retry.ok_or_else(|| failure(GENERIC_FAILURE, "missing suspended request"))?;
                let inner = Rc::clone(&self.inner);
                Ok(future_to_promise(async move {
                    loop {
                        match &pause {
                            DevicePause::Readback(texture) => {
                                let (pixels, revision) = read_pixels(&inner, texture).await?;
                                inner
                                    .borrow_mut()
                                    .graphics
                                    .install_readback(texture, revision, pixels)
                                    .map_err(|error| {
                                        failure(GENERIC_FAILURE, &error.to_string())
                                    })?;
                            }
                            DevicePause::Complete(sequence) => {
                                wait_through(&inner, *sequence).await?
                            }
                            DevicePause::VBlank { .. } => {
                                unreachable!("vblank completes without re-dispatch")
                            }
                        }
                        let result = inner
                            .borrow_mut()
                            .dispatch_device(request.clone(), caller_thread)?;
                        match result {
                            Ok(value) => {
                                if immediate {
                                    schedule_presentation(&inner);
                                }
                                return Ok(value);
                            }
                            Err(next_pause) => pause = next_pause,
                        }
                    }
                })
                .into())
            }
        }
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
        statistics.resolve_bytes = state.backend.resolve_bytes;
        statistics.live_resource_bytes = state.graphics.allocated_bytes();
        statistics.program_render_passes = state.backend.program_render_passes();
        statistics.queued_presents = state
            .programmed
            .queued_presents(state.completed.load(Ordering::Acquire));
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

    /// Explicit readback from a Direct3D 8/9 surface or texture level.
    #[wasm_bindgen(js_name = readbackDeviceSurface)]
    pub async fn readback_device_surface(
        &self,
        device: u64,
        surface: u64,
        level: u32,
    ) -> Result<JsValue, JsValue> {
        let texture = {
            let mut state = self.inner.borrow_mut();
            let BrowserState {
                programmed,
                graphics,
                ..
            } = &mut *state;
            programmed
                .readback_texture(graphics, DeviceHandle(device), DeviceHandle(surface), level)
                .map_err(|error| failure(error.hresult(), &error.to_string()))?
        };
        let (pixels, _) = read_pixels(&self.inner, &texture).await?;
        serialize(&pixels)
    }
}

impl BrowserState {
    fn dispatch_device(
        &mut self,
        request: DeviceRequest,
        caller_thread: u32,
    ) -> Result<Result<JsValue, DevicePause>, JsValue> {
        if self.ready().is_err() {
            let output = self
                .programmed
                .call_after_backend_loss_on_thread(&mut self.graphics, caller_thread, request)
                .map_err(|error| failure(error.hresult(), &error.to_string()))?;
            return Ok(Ok(serialize(&output)?));
        }
        if request.is_present() && !self.backend.can_present() {
            return Err(failure(
                DeviceError::INVALID_CALL.hresult(),
                "canvas exceeds graphics device limits",
            ));
        }
        let vblank_start = match &request {
            DeviceRequest::D3d9Ex {
                request: D3d9ExRequest::WaitForVBlank { now_ns, .. },
            } => Some(*now_ns),
            _ => None,
        };
        let is_present = request.is_present();
        let immediate = request.forces_immediate_present();
        let response = self
            .programmed
            .call_on_thread(&mut self.graphics, caller_thread, request);
        if is_present && response.is_ok() {
            self.defer_present = immediate && self.graphics.pending_present();
        }
        let flush_requested = self.graphics.take_flush_requested();
        if self.graphics.pending_present() && !self.defer_present
            || flush_requested
            || matches!(&response, Err(error) if *error == DeviceError::WAS_STILL_DRAWING)
        {
            self.flush()?;
        }
        match response {
            Ok(output) => {
                let result = serialize(&output)?;
                if let Some(start) = vblank_start
                    && let DeviceResponse::D3d9Ex(D3d9ExResponse::WaitDeadlineNs(deadline)) = output
                {
                    let milliseconds = deadline.saturating_sub(start).div_ceil(1_000_000) as u32;
                    return Ok(Err(DevicePause::VBlank {
                        milliseconds,
                        result,
                    }));
                }
                Ok(Ok(result))
            }
            Err(DeviceError::Readback { texture }) => Ok(Err(DevicePause::Readback(texture))),
            Err(DeviceError::WaitForGpu { through }) => Ok(Err(DevicePause::Complete(through))),
            Err(error) => Err(failure(error.hresult(), &error.to_string())),
        }
    }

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
        self.defer_present = false;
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
                Command::DepthUpload { values, .. } => {
                    self.statistics.uploads += 1;
                    self.statistics.upload_bytes += values.len() as u64 * 4;
                }
                Command::Fence | Command::Timestamp(_) => {}
                Command::CopyDepthStencil { .. } | Command::Blit(_) | Command::Scale(_) => {
                    self.statistics.blits += 1
                }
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

fn timer(milliseconds: u32) -> Result<Promise, JsValue> {
    let global = js_sys::global();
    let schedule =
        Reflect::get(&global, &JsValue::from_str("setTimeout"))?.dyn_into::<Function>()?;
    let interval = JsValue::from(milliseconds);
    Ok(Promise::new(&mut |resolve, reject| {
        if let Err(error) = schedule.call2(&global, &resolve, &interval) {
            let _ = reject.call1(&JsValue::UNDEFINED, &error);
        }
    }))
}

async fn wait_through(inner: &Rc<RefCell<BrowserState>>, sequence: u64) -> Result<(), JsValue> {
    let completion = Arc::new(Mutex::new(Completion::default()));
    {
        let mut state = inner.borrow_mut();
        state.flush()?;
        if state.graphics.completed_sequence() >= sequence {
            return Ok(());
        }
        if sequence > state.graphics.sequence() {
            return Err(failure(GENERIC_FAILURE, "unrecorded graphics completion"));
        }
        let completion = Arc::clone(&completion);
        state.backend.on_completed(move || {
            let waker = {
                let mut state = completion.lock().unwrap_or_else(|error| error.into_inner());
                state.ready = true;
                state.waker.take()
            };
            if let Some(waker) = waker {
                waker.wake();
            }
        });
    }
    std::future::poll_fn(|ctx| {
        let mut state = completion.lock().unwrap_or_else(|error| error.into_inner());
        if state.ready {
            Poll::Ready(())
        } else {
            state.waker = Some(ctx.waker().clone());
            Poll::Pending
        }
    })
    .await;
    let mut state = inner.borrow_mut();
    if state.ready().is_ok() {
        state.graphics.complete_through(sequence);
    }
    Ok(())
}

fn schedule_presentation(inner: &Rc<RefCell<BrowserState>>) {
    {
        let mut state = inner.borrow_mut();
        if state.frame_scheduled
            || (!state.defer_present && !state.direct_draw.has_pending_presentation())
        {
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
            (ready || state.defer_present) && state.flush().is_ok()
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
    let pixels = readback.await?;
    inner.borrow_mut().statistics.readback_bytes += pixels.bytes.len() as u64;
    Ok((pixels, revision))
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
