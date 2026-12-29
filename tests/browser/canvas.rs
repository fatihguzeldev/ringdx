//! Separate fixture so allocator instrumentation cannot affect any ordinary
//! browser workload. Run WORKLOADS=canvas node tests/browser/run.mjs.
#![cfg(target_arch = "wasm32")]
#[path = "canvas/checks.rs"]
mod checks;
#[path = "canvas/effects.rs"]
mod effects;
#[path = "canvas/generation.rs"]
mod generation;
#[path = "canvas/scenes.rs"]
mod scenes;
#[path = "../../src/test_alloc.rs"]
mod test_alloc;
use ringdx::{
    direct2d as d2, direct3d11 as d3, directwrite as dw, dxgi,
    graphics::{PixelFormat, Renderer as _},
    webgpu::Renderer,
};
use scenes::Scene;
use std::{cell::Cell, rc::Rc};
use wasm_bindgen::prelude::*;

fn js(e: impl std::fmt::Debug) -> JsValue {
    JsValue::from_str(&format!("{e:?}"))
}
fn time(clock: &js_sys::Function) -> f64 {
    clock.call0(&JsValue::UNDEFINED).unwrap().as_f64().unwrap()
}
const FORMAT: PixelFormat = PixelFormat::Abgr8888;
const ALPHA: d2::AlphaMode = d2::AlphaMode::Premultiplied;
const NEAREST: d2::Interpolation = d2::Interpolation::Nearest;
fn bitmap(d: &d2::Device, size: [u32; 2]) -> d2::Result<d2::Bitmap> {
    d.create_bitmap(size, FORMAT, ALPHA, [96.; 2], None)
}
fn devices(
    renderer: &Renderer,
    adapter: dxgi::Adapter,
) -> Result<(d3::Device, d2::Device), JsValue> {
    let device = d3::Device::new(adapter, renderer);
    let f = d2::Factory::new(d2::FactoryType::SingleThreaded, [96.; 2]).map_err(js)?;
    let d = f
        .create_device(device.dxgi_device(), renderer)
        .map_err(js)?;
    Ok((device, d))
}

#[wasm_bindgen]
pub struct Probe {
    renderer: Renderer,
    d: d2::Device,
    scene: Option<Scene>,
}
#[wasm_bindgen]
pub async fn setup() -> Result<Probe, JsValue> {
    let renderer = Renderer::new(None).await.map_err(js)?;
    let factory = dxgi::Factory::new(vec![dxgi::AdapterDesc::new(900)]).map_err(js)?;
    let (_, d) = devices(&renderer, factory.enum_adapter(0).map_err(js)?)?;
    Ok(Probe {
        renderer,
        d,
        scene: None,
    })
}

#[wasm_bindgen]
impl Probe {
    pub async fn prepare(
        &mut self,
        name: &str,
        clock: &js_sys::Function,
    ) -> Result<Vec<f64>, JsValue> {
        self.scene = None;
        let size = if name.ends_with("-4k") {
            [3840, 2160]
        } else {
            [512; 2]
        };
        let output = bitmap(&self.d, size).map_err(js)?;
        let target = self.d.create_render_target(&output).map_err(js)?;
        let source = Rc::new(scenes::Tiles::default());
        let start = time(clock);
        let (paint, alloc) =
            test_alloc::measure(|| scenes::prepare(&self.d, &output, size, name, source.clone()));
        let create = time(clock) - start;
        let mut paint = paint.map_err(js)?;
        let mut windows = vec![];
        if name == "windows-64" {
            let dx = self.d.dxgi_device();
            let factory = dx.adapter().parent();
            let mut images = vec![];
            for _ in 0..64 {
                let chain = factory
                    .create_swap_chain(
                        dx,
                        &mut self.renderer,
                        dxgi::SwapChainDesc {
                            width: 64,
                            height: 64,
                            format: FORMAT,
                            buffer_count: 1,
                            effect: dxgi::SwapEffect::Sequential,
                            output: dxgi::Output::Headless,
                        },
                    )
                    .await
                    .map_err(js)?;
                let surface = chain.get_buffer(0).map_err(js)?;
                let target = self
                    .d
                    .create_surface_render_target(surface, ALPHA, [96.; 2])
                    .map_err(js)?;
                images.push(target.target().unwrap());
                windows.push(chain);
            }
            let white = self.d.create_solid_color_brush([1.; 4]);
            paint = Box::new(move |t, _| {
                for image in &images {
                    t.set_target(Some(image));
                    t.fill_rectangle([1., 1., 63., 63.], &white);
                }
                Ok(())
            });
        }
        self.scene = Some(Scene {
            target,
            output,
            paint,
            source,
            index: 0,
            _windows: windows,
        });
        Ok(vec![
            create,
            alloc.calls as f64,
            alloc.bytes as f64,
            alloc.peak as f64,
        ])
    }

    pub async fn frame(&mut self, clock: &js_sys::Function) -> Result<Vec<f64>, JsValue> {
        let scene = self.scene.as_mut().unwrap();
        let t = &mut scene.target;
        let start = time(clock);
        let before = self.renderer.statistics();
        let old = t.glyph_cache_misses();
        let (paint, packing) = test_alloc::measure(|| {
            t.begin_draw();
            (scene.paint)(t, scene.index)
        });
        paint.map_err(js)?;
        let mid = time(clock);
        let (end, submit) = test_alloc::measure(|| t.end_draw(&mut self.renderer));
        end.map_err(js)?;
        let sent = time(clock);
        self.renderer.wait().await.map_err(js)?;
        let done = time(clock);
        let after = self.renderer.statistics();
        if after.readbacks != before.readbacks {
            return Err(js("unexpected draw readback"));
        }
        scene.index += 1;
        Ok(vec![
            mid - start,
            sent - mid,
            done - sent,
            done - start,
            packing.calls as f64,
            packing.bytes as f64,
            packing.peak as f64,
            submit.calls as f64,
            submit.bytes as f64,
            submit.peak as f64,
            (after.draws - before.draws) as f64,
            (after.render_passes - before.render_passes) as f64,
            (after.geometry_bytes_uploaded - before.geometry_bytes_uploaded) as f64,
            (after.texture_bytes_uploaded - before.texture_bytes_uploaded) as f64,
            (after.texture_uploads - before.texture_uploads) as f64,
            (t.glyph_cache_misses() - old) as f64,
            scene.source.pixels.take() as f64,
            (after.geometry_bytes_packed - before.geometry_bytes_packed) as f64,
            (after.geometry_bytes_reused - before.geometry_bytes_reused) as f64,
            after.cached_indexed_bytes as f64,
        ])
    }

    pub async fn verify_result(&mut self, name: &str) -> Result<Vec<u8>, JsValue> {
        let scene = self.scene.as_ref().unwrap();
        let source = scene
            .target
            .target()
            .unwrap_or_else(|| scene.output.clone());
        let [x, y] = match name {
            "effects-4k" | "blur-4k" | "blend-4k" | "layer-4k" => [1920, 1080],
            "mesh-zoom" => [160, 160],
            "glyphs-1000" | "glyphs-10000" | "mixed-list" | "emoji-5000" | "color-20000" => [1, 6],
            "paths-500" => [20, 20],
            "windows-64" => [16, 16],
            _ => [1, 1],
        };
        let pixel = read_pixel(&mut self.renderer, &self.d, &source, [x, y]).await?;
        if pixel[3] == 0 {
            return Err(js((name, "transparent output", pixel)));
        }
        if let Some(expected) = match name {
            "effects-4k" | "blur-4k" => Some([27, 27, 27, 128]),
            "blend-4k" => Some([64, 32, 16, 255]),
            "layer-4k" => Some([0, 128, 0, 128]),
            "source-8k" => Some([48, 80, 170, 255]),
            "emoji-5000" | "color-20000" => Some([255, 0, 0, 255]),
            "windows-64" | "sprites" | "sprite-update" => Some([255; 4]),
            "mesh-zoom" => Some([0, 255, 0, 255]),
            _ => None,
        } && pixel.iter().zip(expected).any(|(v, e)| v.abs_diff(e) > 1)
        {
            return Err(js((name, "pixel", pixel, expected)));
        }
        Ok(pixel.to_vec())
    }
}
async fn read_pixel(
    renderer: &mut Renderer,
    d: &d2::Device,
    b: &d2::Bitmap,
    [x, y]: [u32; 2],
) -> Result<[u8; 4], JsValue> {
    let read = d
        .create_readback_bitmap([1, 1], b.pixel_format(), b.alpha_mode(), [96.; 2])
        .map_err(js)?;
    read.copy_from_bitmap(renderer, [0, 0], b, [x, y, x + 1, y + 1])
        .map_err(js)?;
    let map = read.map_read(renderer).await.map_err(js)?;
    let result = map.read(|v| v[..4].try_into().unwrap()).map_err(js)?;
    map.unmap();
    Ok(result)
}
