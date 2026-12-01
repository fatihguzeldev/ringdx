#[wasm_bindgen]
impl Probe {
    pub async fn verify_timestamp_queries(&mut self) -> Result<(), JsValue> {
        use d3d::programmed::{Factory, PresentationParameters, QueryIssue, QueryType, Version};
        let d = Factory::new(Version::D3d9)
            .create_device(
                1,
                1,
                PresentationParameters::windowed(4, 4, PixelFormat::Argb8888),
            )
            .map_err(js)?;
        let backend = &mut self.renderer;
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
                if ticks[0] > ticks[2] || ticks[1] == 0 || valid != [0; 4] {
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
