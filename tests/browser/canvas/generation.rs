//! Host-owned inventory. Both preferences are aliases of the same selected
//! device. AdapterInfo is not a key for deduplicating physical hardware.
use super::*;
use ringdx::{direct3d::d3d12, dxcore};
use wasm_bindgen_futures::JsFuture;

fn snapshot(id: u64, r: &Renderer) -> dxgi::AdapterSnapshot {
    dxgi::AdapterSnapshot::for_renderer(dxgi::AdapterDesc::new(id), vec![], r)
        .with_preferences(true, true)
}

fn single(factory: &dxgi::Factory) -> Result<dxgi::Adapter, JsValue> {
    let adapter = factory.enum_adapter(0).map_err(js)?;
    for preference in 0..3 {
        let first = factory
            .enum_adapter_by_gpu_preference(0, preference)
            .map_err(js)?;
        if !first.same_identity(&adapter)
            || !matches!(
                factory.enum_adapter_by_gpu_preference(1, preference),
                Err(dxgi::Error::NOT_FOUND)
            )
        {
            return Err(js(("duplicate adapter", preference)));
        }
    }
    Ok(adapter)
}

async fn replay(
    renderer: &mut Renderer,
    d: &d2::Device,
    split: &js_sys::Function,
    first: impl FnOnce() -> Result<(), JsValue>,
) -> Result<Vec<f64>, JsValue> {
    let output = bitmap(d, [32; 2]).map_err(js)?;
    let mut target = d.create_render_target(&output).map_err(js)?;
    let path = d
        .factory()
        .create_rectangle_geometry([0.25, 0.25, 30., 30.])
        .map_err(js)?;
    let memory = d
        .create_filled_geometry_realization(&path, 0.25)
        .map_err(js)?;
    let color = d.create_solid_color_brush([0., 1., 0., 1.]);
    let mut results = Vec::new();
    let mut first = Some(first);
    for phase in 0..2 {
        let prior = renderer.statistics();
        target.begin_draw();
        target.draw_geometry_realization(&memory, &color);
        target.end_draw(renderer).map_err(js)?;
        renderer.wait().await.map_err(js)?;
        let current = renderer.statistics();
        let bytes = current.texture_bytes_uploaded - prior.texture_bytes_uploaded;
        if (phase == 0) != (bytes > 0) {
            return Err(js(("unexpected realization upload", phase, bytes)));
        }
        results.push(bytes as f64);
        let pixel = read_pixel(renderer, d, &output, [8, 8]).await?;
        if pixel != [0, 255, 0, 255] {
            return Err(js(("bad realization", pixel)));
        }
        split.call0(&JsValue::UNDEFINED)?;
        if let Some(first) = first.take() {
            first()?;
        }
    }
    Ok(results)
}

#[wasm_bindgen]
impl Probe {
    pub async fn replace_device(
        &mut self,
        destroy: &js_sys::Function,
        split: &js_sys::Function,
    ) -> Result<Vec<f64>, JsValue> {
        self.scene = None;
        let renderer = &mut self.renderer;
        let initial = snapshot(7, renderer);
        let registry = dxgi::AdapterRegistry::new(vec![initial.clone()]).map_err(js)?;
        let frozen = registry.create_factory();
        let live = dxcore::Factory::new(&frozen);
        let old = single(&frozen)?;
        let (producer, d) = devices(renderer, old.clone())?;
        let shared = d3::SharedTextures::default();
        let mut texture = producer
            .create_texture_2d(
                d3::Texture2DDesc {
                    width: 2,
                    height: 2,
                    mip_levels: 1,
                    format: PixelFormat::Argb8888,
                    bind: d3::TextureBind::RENDER_TARGET | d3::TextureBind::SHADER_RESOURCE,
                    usage: d3::TextureUsage::Default,
                },
                None,
            )
            .map_err(js)?;
        shared.export_keyed(&mut texture).map_err(js)?;
        let token = texture.shared_token().ok_or_else(|| js("missing token"))?;
        let pool = d3d12::Devices::default();
        let explicit = pool.create(1, old.clone(), renderer).map_err(js)?;
        let mut result = vec![
            explicit.texture_limit() as f64,
            explicit.feature_level().unwrap_or(0) as f64,
            explicit.qualification().resource_binding_tier as f64,
        ];
        result.extend(
            replay(renderer, &d, split, || {
                registry
                    .publish(vec![
                        initial,
                        dxgi::AdapterSnapshot::new(dxgi::AdapterDesc::new(8), vec![]),
                    ])
                    .map_err(js)?;
                let survivor = registry.create_factory().enum_adapter(0).map_err(js)?;
                if frozen.is_current()
                    || !survivor.same_identity(&old)
                    || shared.open(&producer, token).map_err(js)?.is_none()
                {
                    return Err(js("lost survivor on unrelated inventory change"));
                }
                Ok(())
            })
            .await?,
        );
        JsFuture::from(js_sys::Promise::resolve(
            &destroy.call0(&JsValue::UNDEFINED)?,
        ))
        .await?;
        if producer.dxgi_device().removal_reason().is_ok() || explicit.removal_reason().is_ok() {
            return Err(js("destroyed device still live before inventory change"));
        }
        let mut replacement = Renderer::new(None).await.map_err(js)?;
        let luid = registry.allocate_luid().map_err(js)?;
        registry
            .publish(vec![snapshot(luid, &replacement)])
            .map_err(js)?;
        let current = single(&registry.create_factory())?;
        if !matches!(live.adapter_by_luid(7), Err(dxgi::Error::DEVICE_REMOVED))
            || old.is_valid()
            || old.same_identity(&current)
            || current.desc().luid != luid
            || single(&frozen)?.desc().luid != 7
        {
            return Err(js("stale inventory after loss"));
        }
        let (consumer, next) = devices(&replacement, current.clone())?;
        if !matches!(
            shared.open(&consumer, token),
            Err(d3::Error::INVALID_ARGUMENT)
        ) {
            return Err(js("old share escaped device generation"));
        }
        let requalified = pool.create(1, current, &replacement).map_err(js)?;
        let limit = requalified.texture_limit();
        if limit != replacement.device_limits().texture_2d
            || limit >= explicit.texture_limit()
            || requalified.qualification().resource_binding_tier >= 2
        {
            return Err(js((
                "stale qualification",
                limit,
                requalified.qualification(),
            )));
        }
        result.extend([
            limit as f64,
            requalified.feature_level().unwrap_or(0) as f64,
            requalified.qualification().resource_binding_tier as f64,
        ]);
        result.extend(replay(&mut replacement, &next, split, || Ok(())).await?);
        Ok(result)
    }
}
