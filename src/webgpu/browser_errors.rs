use crate::graphics::{DeviceLoss, DeviceLossReason};
use std::sync::{
    Arc,
    atomic::{AtomicU8, Ordering},
};
use wasm_bindgen::{JsCast, JsValue, closure::Closure, prelude::wasm_bindgen};

#[wasm_bindgen]
extern "C" {
    pub(super) type ScopeDevice;
    #[wasm_bindgen(method, js_name = pushErrorScope)]
    pub(super) fn push_error_scope(this: &ScopeDevice, filter: &str);
    #[wasm_bindgen(method, js_name = popErrorScope)]
    pub(super) fn pop_error_scope(
        this: &ScopeDevice,
    ) -> js_sys::Promise<js_sys::JsNullable<JsValue>>;

    type ErrorEvent;
    #[wasm_bindgen(method, getter)]
    fn error(this: &ErrorEvent) -> JsValue;

    #[wasm_bindgen(js_name = GPUOutOfMemoryError)]
    type OutOfMemory;
    #[wasm_bindgen(js_name = GPUValidationError)]
    type Validation;
}

pub(super) fn observe_uncaptured(
    device: &wgpu::webgpu::GpuDevice,
    fault: Arc<AtomicU8>,
    loss: DeviceLoss,
) {
    // wgpu's WebGPU error conversion panics on GPUInternalError.
    let on_error = Closure::<dyn FnMut(ErrorEvent)>::new(move |event: ErrorEvent| {
        let failure = event.error();
        let code = if failure.is_instance_of::<OutOfMemory>() {
            2
        } else if failure.is_instance_of::<Validation>() {
            1
        } else {
            3
        };
        fault.fetch_max(code, Ordering::Release);
        if code == 3 {
            loss.report_reason(DeviceLossReason::DriverInternal);
        }
    });
    device.set_onuncapturederror(Some(on_error.into_js_value().unchecked_ref()));
}
