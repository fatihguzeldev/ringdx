#[wasm_bindgen]
impl Probe {
    pub async fn verify_browser_profiles(&mut self) -> Result<Vec<u32>, JsValue> {
        use ringdx::{
            direct3d11::{
                Error,
                abi::{ContextMethod, DeviceMethod, Export, Process, ReturnValue},
                creation::{DRIVER_HARDWARE, SDK_VERSION},
                qualify_feature_level,
                queries::{FEATURE_D3D11_OPTIONS1, FEATURE_D3D11_OPTIONS2},
            },
            dxgi::{AdapterDesc, Factory},
            graphics::PointerWidth,
        };

        let renderer = &mut self.renderer;
        let factory = Factory::new(vec![AdapterDesc::new(320)]).map_err(js)?;
        let levels = [0xa000, 0xa100, 0xb000, 0xb100];
        let mut profiles = Vec::new();
        for level in levels {
            let supported = qualify_feature_level(renderer, Some(&[level])).is_ok();
            let mut profile = [level, u32::from(supported), 0, 0, 0];
            for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
                let mut host = FeatureLevelGuest {
                    width,
                    memory: [0; 2048],
                    interfaces: Vec::new(),
                    window: None,
                };
                let mut process = Process::new(factory.clone());
                host.words(8, &[level]);
                let frame =
                    host.export_frame(&[0, DRIVER_HARDWARE, 0, 0, 8, 1, SDK_VERSION, 24, 40, 48]);
                let completion = process
                    .invoke_export(&mut host, renderer, Export::D3D11CreateDevice, frame)
                    .await
                    .map_err(js)?;
                let device = host.pointer(24).map_err(js)?;
                let context = host.pointer(48).map_err(js)?;
                if !supported {
                    if completion.value != ReturnValue::HResult(Error::UNSUPPORTED.0)
                        || device != 0
                        || context != 0
                        || !host.interfaces.is_empty()
                    {
                        return Err(js(format!(
                            "Unqualified {level:#x}/{width:?} leaked a device: {completion:?}"
                        )));
                    }
                    continue;
                }
                if completion.value != ReturnValue::HResult(0)
                    || device == 0
                    || context == 0
                    || host.memory[40..44] != level.to_le_bytes()
                {
                    return Err(js(format!(
                        "Admitted {level:#x}/{width:?} failed creation: {completion:?}"
                    )));
                }
                process
                    .invoke(
                        &mut host,
                        renderer,
                        context,
                        ContextMethod::GetDevice as u32,
                        &[72],
                    )
                    .await
                    .map_err(js)?;
                if host.pointer(72).map_err(js)? != device {
                    return Err(js("Browser profile published different device identities"));
                }
                let feature = DeviceMethod::CheckFeatureSupport as u32;
                process
                    .invoke(
                        &mut host,
                        renderer,
                        device,
                        feature,
                        &[u64::from(FEATURE_D3D11_OPTIONS1), 128, 16],
                    )
                    .await
                    .map_err(js)?;
                process
                    .invoke(
                        &mut host,
                        renderer,
                        device,
                        feature,
                        &[u64::from(FEATURE_D3D11_OPTIONS2), 144, 32],
                    )
                    .await
                    .map_err(js)?;
                let tiled = u32::from_le_bytes(host.memory[128..132].try_into().unwrap());
                let options2_tiled = u32::from_le_bytes(host.memory[160..164].try_into().unwrap());
                if tiled != options2_tiled {
                    return Err(js("Browser profile published inconsistent tiled tiers"));
                }
                if width == PointerWidth::Bits32 {
                    profile[2] = tiled;
                    profile[3] = u32::from_le_bytes(host.memory[148..152].try_into().unwrap());
                    profile[4] = u32::from_le_bytes(host.memory[164..168].try_into().unwrap());
                } else if profile[2] != tiled
                    || profile[3].to_le_bytes() != host.memory[148..152]
                    || profile[4].to_le_bytes() != host.memory[164..168]
                {
                    return Err(js(
                        "Browser profile capabilities differed across guest widths",
                    ));
                }
                process.retire(&mut host);
            }
            profiles.extend(profile);
        }
        Ok(profiles)
    }
}
