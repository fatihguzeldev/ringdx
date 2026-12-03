#[wasm_bindgen]
impl Probe {
    pub async fn verify_timestamp_queries(&mut self, query_reads: &js_sys::Function) -> Result<(), JsValue> {
        use d3d::programmed::{Factory, PresentationParameters, QueryIssue, QueryType, Version};
        let d = Factory::new(Version::D3d9)
            .create_device(
                1,
                1,
                PresentationParameters::windowed(4, 4, PixelFormat::Argb8888),
            )
            .map_err(js)?;
        let backend = &mut self.renderer;
        let count_reads = || query_reads.call0(&JsValue::UNDEFINED).map(|value| value.as_f64().unwrap());
        let starting_reads = count_reads()?;
        if !d.query_supported(backend, QueryType::Timestamp) {
            if d.create_timer_query(backend, QueryType::Timestamp).is_ok() {
                return Err(js("timestamp probe and creation disagree"));
            }
            return Ok(());
        }
        let mut begin = d
            .create_timer_query(backend, QueryType::Timestamp)
            .map_err(js)?;
        let mut end = d
            .create_timer_query(backend, QueryType::Timestamp)
            .map_err(js)?;
        let mut frequency = d
            .create_timer_query(backend, QueryType::TimestampFrequency)
            .map_err(js)?;
        let mut interval = d
            .create_timer_query(backend, QueryType::TimestampDisjoint)
            .map_err(js)?;
        d.issue_timer(backend, &mut interval, QueryIssue::Begin)
            .map_err(js)?;
        for q in [&mut begin, &mut frequency, &mut end, &mut interval] {
            d.issue_timer(backend, q, QueryIssue::End).map_err(js)?
        }
        backend.wait().await.map_err(js)?;
        if !d.timer_data(&interval, None).map_err(js)? || count_reads()? != starting_reads {
            return Err(js("D3D9 timestamp readiness mapped a CPU staging buffer"));
        }
        let mut ticks = [0; 3];
        let mut valid = [0xff; 4];
        for _ in 0..32 {
            backend.wait().await.map_err(js)?;
            let mut ready = d.timer_data(&interval, Some(&mut valid)).map_err(js)?;
            for (dst, q) in ticks.iter_mut().zip([&begin, &frequency, &end]) {
                let mut value = [0; 8];
                ready &= d.timer_data(q, Some(&mut value)).map_err(js)?;
                *dst = u64::from_le_bytes(value);
            }
            if ready {
                if ticks[0] > ticks[2] || ticks[1] == 0 || valid != [0; 4]
                    || count_reads()? != starting_reads + 4.0
                {
                    return Err(js(("invalid GPU clock", ticks, valid)));
                }
                // Issue again after all mappings have retired, keeping the first query alive.
                d.issue_timer(backend, &mut end, QueryIssue::End)
                    .map_err(js)?;
                for _ in 0..32 {
                    backend.wait().await.map_err(js)?;
                    let mut later = [0; 8];
                    if d.timer_data(&end, Some(&mut later)).map_err(js)? {
                        let mut earlier = [0; 8];
                        d.timer_data(&begin, Some(&mut earlier)).map_err(js)?;
                        return if u64::from_le_bytes(earlier) == ticks[0]
                            && u64::from_le_bytes(later) >= ticks[2]
                        {
                            Ok(())
                        } else {
                            Err(js("reused timestamp slot changed an earlier result"))
                        };
                    }
                }
                return Err(js("reissued timestamp did not retire"));
            }
        }
        Err(js("GPU timestamp readback did not retire"))
    }
}

/// Create a separate renderer so the test can destroy just its GPUDevice.
#[wasm_bindgen]
pub struct LossProbe {
    device: d3d::programmed::Device,
    _renderer: Renderer,
}
#[wasm_bindgen]
pub async fn setup_loss_probe() -> Result<LossProbe, JsValue> {
    use d3d::programmed::{AdapterContext, PresentationParameters, direct3d_create9ex};
    let renderer = Renderer::new(None).await.map_err(js)?;
    let device = direct3d_create9ex(
        32,
        AdapterContext::for_renderer(Default::default(), &renderer),
    )
    .map_err(js)?
    .create_device(
        1,
        1,
        PresentationParameters::windowed(1, 1, PixelFormat::Argb8888),
    )
    .map_err(js)?;
    Ok(LossProbe {
        device,
        _renderer: renderer,
    })
}
#[wasm_bindgen]
impl LossProbe {
    pub fn removed(&self) -> bool {
        self.device.check_device_state() == Err(d3d::programmed::Error::DEVICE_REMOVED)
    }
}

#[wasm_bindgen]
impl Probe {
    pub async fn verify_d3d11_timestamps(&mut self, query_reads: &js_sys::Function) -> Result<(), JsValue> {
        use ringdx::{direct3d11, dxgi, graphics::Renderer as _};

        let backend = &mut self.renderer;
        let count_reads = || query_reads.call0(&JsValue::UNDEFINED).map(|value| value.as_f64().unwrap());
        let starting_reads = count_reads()?;
        let factory = dxgi::Factory::new(vec![dxgi::AdapterDesc::new(0)]).map_err(js)?;
        let device = direct3d11::Device::new(factory.enum_adapter(0).map_err(js)?, backend);
        let Some(frequency) = backend.timestamp_frequency() else {
            return if matches!(device.create_timestamp_query(), Err(direct3d11::Error::UNSUPPORTED)) {
                Ok(())
            } else {
                Err(js("Timestamp query admitted without a GPU clock"))
            };
        };
        let context = device.immediate_context();
        let first = device.create_timestamp_query().map_err(js)?;
        let second = device.create_timestamp_query().map_err(js)?;
        let interval = device.create_timestamp_disjoint_query().map_err(js)?;
        let recorded = device.create_timestamp_disjoint_query().map_err(js)?;
        context.begin_timestamp_disjoint(backend, &interval).map_err(js)?;
        let words = 16_384 * 4;
        let buffer = device.create_storage_buffer(direct3d11::BufferDesc {
            byte_width: words * 4,
            usage: direct3d11::BufferUsage::Default,
            bind: direct3d11::BufferBind::UNORDERED_ACCESS,
        }, direct3d11::BufferLayout::Structured { stride: 4 }, None).map_err(js)?;
        let view = device.create_buffer_unordered_access_view(&buffer, 0..words).map_err(js)?;
        let shader = device.create_compute_shader(&modern_shader_bytes::compute_fill_shader()).map_err(js)?;
        context.end_timestamp(backend, &first).map_err(js)?;
        let mut deferred = device.create_deferred_context().map_err(js)?;
        deferred.begin_timestamp_disjoint(&recorded).map_err(js)?;
        deferred.set_compute_shader(Some(&shader)).map_err(js)?;
        deferred.set_compute_unordered_access_view(0, Some(&view)).map_err(js)?;
        for _ in 0..4 { deferred.dispatch([words / 4, 1, 1]).map_err(js)?; }
        deferred.end_timestamp(&second).map_err(js)?;
        let commands = deferred.finish_command_list().map_err(js)?;
        context.execute_command_list(backend, &commands).map_err(js)?;
        context.end_timestamp_disjoint(backend, &interval).map_err(js)?;
        backend.wait().await.map_err(js)?;
        if count_reads()? != starting_reads {
            return Err(js("Issuing timestamp queries mapped a CPU staging buffer"));
        }
        for _ in 0..32 {
            backend.wait().await.map_err(js)?;
            if let (Some(first), Some(last), Some(immediate), Some(replayed)) = (
                context.get_timestamp_data(&first).map_err(js)?,
                context.get_timestamp_data(&second).map_err(js)?,
                context.get_timestamp_disjoint_data(&interval).map_err(js)?,
                context.get_timestamp_disjoint_data(&recorded).map_err(js)?,
            ) {
                if count_reads()? != starting_reads + 6.0 {
                    return Err(js("Observing six timestamp markers did not map each value exactly once"));
                }
                return if first < last
                    && immediate.frequency == frequency && !immediate.disjoint
                    && replayed == immediate
                {
                    Ok(())
                } else {
                    Err(js(("D3D11 GPU clock differs", first, last, immediate, replayed)))
                };
            }
        }
        Err(js("D3D11 timestamps did not retire"))
    }
}
