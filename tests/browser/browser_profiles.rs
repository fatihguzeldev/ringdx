include!("d3d12_profile.rs");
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

#[wasm_bindgen]
impl Probe {
    pub async fn verify_d3d12_profile(&mut self) -> Result<JsValue, JsValue> {
        use ringdx::{
            direct3d::d3d12::Devices,
            direct3d11::{
                Error,
                abi::{Export, Interface, Process, ReturnValue},
            },
            dxgi::{AdapterDesc, Factory},
            graphics::PointerWidth,
        };
        let renderer = &mut self.renderer;
        let factory = Factory::new(vec![AdapterDesc::new(321)]).map_err(js)?;
        let device = Devices::default()
            .create(1, factory.enum_adapter(0).map_err(js)?, renderer)
            .map_err(js)?;
        let q = device.qualification();
        let level = expected_explicit_level(renderer, &device)?;
        if level >= 0xb000 {
            let wide = renderer.supports_folded_atlas_planes()
                && renderer.sampled_atlas_extent() >= 16_384
                && renderer.supports_d3d11_1_unordered_access();
            if q.resource_binding_tier != if wide { 2 } else { 1 } {
                return Err(js(format!("Wrong descriptor tier at {level:#x}: {q:?}")));
            }
        }
        if device.feature_level().unwrap_or(0) != level {
            return Err(js(format!("Explicit profile mismatch: expected {level:#x}, reported {q:?}")));
        }
        for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
            for minimum in [0xb000, 0xb100, 0xc000, 0xc100, 0xc200] {
                let mut host = FeatureLevelGuest {
                    width,
                    memory: [0; 2048],
                    interfaces: Vec::new(),
                    window: None,
                };
                let iid = if minimum == 0xb000 { Interface::Device12_3 } else { Interface::Device12 };
                host.memory[64..80].copy_from_slice(&iid.iid());
                let mut process = Process::new(factory.clone());
                for output in [0, 24] {
                    let frame = host.export_frame(&[0, minimum, 64, output]);
                    let result = process
                        .invoke_export(&mut host, renderer, Export::D3D12CreateDevice, frame)
                        .await
                        .map_err(js)?;
                    let supported = minimum <= level && minimum != 0xc200;
                    let expected = if supported { u32::from(output == 0) } else { Error::UNSUPPORTED.0 };
                    let published = supported && output != 0;
                    if result.value != ReturnValue::HResult(expected)
                        || (host.pointer(24).map_err(js)? != 0) != published
                        || host.interfaces.is_empty() == published
                    {
                        return Err(js(format!(
                            "D3D12CreateDevice({minimum:#x}, {width:?}, {output}) returned {result:?} at {level:#x}"
                        )));
                    }
                }
                if minimum == 0xb000 {
                    // Check the explicit path even on an adapter below the public minimum.
                    if level == 0 {
                        process.bind_d3d12_device(&mut host, renderer, 0, 24).map_err(js)?;
                    }
                    let native = host.pointer(24).map_err(js)?;
                    if level != 0 {
                        host.memory[704..720].copy_from_slice(&Interface::Device12_16.iid());
                        process.invoke(&mut host, renderer, native, 0, &[704, 720]).await.map_err(js)?;
                        let newer = host.pointer(720).map_err(js)?;
                        for version in [618, 620] {
                            host.words(736, &[0xcccccccc; 4]);
                            process.invoke(&mut host, renderer, newer, 103, &[53, 736, 16, version]).await.map_err(js)?;
                            if host.memory[736..752] != *bytemuck::cast_slice::<u32,u8>(&[0,10,0,0]) {
                                return Err(js(format!("ExecuteIndirect tier mismatch for SDK {version} ({width:?})")));
                            }
                        }
                        host.memory[768..784].copy_from_slice(&Interface::CommandSignature12.iid());
                        for (stride, count, tag) in [(16,1,0),(32,1,0),(32,2,3)] {
                            host.words(800,&[stride,count,832,0,0,0]);
                            host.words(832,&[tag,0,0,0,0,0,0,0]);
                            process.invoke(&mut host, renderer, native,41,&[800,0,768,864]).await.map_err(js)?;
                            let signature = host.pointer(864).map_err(js)?;
                            process.invoke(&mut host, renderer, signature,2,&[]).await.map_err(js)?;
                        }
                    }
                    let p = host.pointer_bytes();
                    host.words(256, &[5]);
                    host.words(256 + p, &[320, 0]);
                    host.words(320, &[0xc200, 0xb000, 0xc000, 0xb100, 0xc100]);
                    host.words(448, &[0x60]);
                    // Keep OPTIONS1 separate from the D3D11On12 outputs at 480.
                    for query in [[2, 256, (3 * p) as u64], [0, 352, 60], [8, 416, 24]] {
                        process.invoke(&mut host, renderer, native, 13, &query).await.map_err(js)?;
                    }
                    let model = process.invoke(&mut host, renderer, native, 13, &[7, 448, 4]).await;
                    let word = |i| u32::from_le_bytes(host.memory[i..i + 4].try_into().unwrap());
                    let model_matches = match q.shader_model {
                        0 => model == Err(Error::UNSUPPORTED),
                        v => model == Ok(0) && word(448) == v.min(0x60),
                    };
                    let wave_words = [416, 420, 424].map(word);
                    let waves = match q.wave_lanes {
                        Some([min,max]) => [1,min,max],
                        None => [0;3],
                    };
                    if word(256 + 2 * p) != level
                        || wave_words != waves
                        || word(432) != 1
                        || word(364) != q.tiled_resources_tier
                        || word(368) != q.resource_binding_tier
                        || word(408) != q.resource_heap_tier
                        || !model_matches
                    {
                        return Err(js(format!("D3D12 guest queries disagree with device {width:?}")));
                    }
                    if level != 0 {
                        host.memory[512..528].copy_from_slice(&Interface::Resource12.iid());
                        // RGBA8 has one 64 KiB tile in either dimension. The
                        // guest must be able to create exactly what was queried.
                        for (dimension, w, h, depth, tier) in [(3, 128, 128, 1, 1), (4, 32, 32, 16, 3)] {
                            host.words(544, &[dimension, 0, 0, 0, w, 0, h, 0x10000 | depth, 28, 1, 0, 2, 0, 0]);
                            host.words(608, &[0, 0]);
                            let created = process.invoke(&mut host, renderer, native, 30, &[544, 0, 0, 512, 608]).await;
                            let resource = host.pointer(608).map_err(js)?;
                            if q.tiled_resources_tier < tier {
                                if created != Err(Error::UNSUPPORTED) || resource != 0 {
                                    return Err(js(format!("D3D12 reserved dimension {dimension} at tier {} returned {created:?}", q.tiled_resources_tier)));
                                }
                                continue;
                            }
                            created.map_err(js)?;
                            process.invoke(&mut host, renderer, native, 42, &[resource, 624, 0, 628, 0, 0, 0]).await.map_err(js)?;
                            if host.memory[624..640] != *bytemuck::cast_slice::<u32, u8>(&[1, w, h, depth]) {
                                return Err(js(format!("D3D12 reserved tile shape {dimension}, {width:?}")));
                            }
                            process.invoke(&mut host, renderer, resource, 2, &[]).await.map_err(js)?;
                        }
                    }
                    if level == 0 {
                        host.memory[480..500].fill(0xcc);
                    }
                    let frame = host.export_frame(&[native as u32, 0, 324, 1, 0, 0, 0, 480, 488, 496]);
                    let result = process.invoke_export(&mut host, renderer, Export::D3D11On12CreateDevice, frame)
                        .await.map_err(js)?;
                    let expected = if level == 0 { Error::UNSUPPORTED.0 } else { 0 };
                    if result.value != ReturnValue::HResult(expected)
                        || level == 0 && host.memory[480..500] != [0xcc; 20]
                        || level != 0 && (host.pointer(480).map_err(js)? == 0
                            || host.pointer(488).map_err(js)? == 0
                            || host.memory[496..500] != 0xb000u32.to_le_bytes())
                    {
                        return Err(js(format!("D3D11On12 creation {width:?} at {level:#x}: {result:?}")));
                    }
                }
                process.retire(&mut host);
            }
        }
        let report = js_sys::Object::new();
        for (key, value) in [
            ("featureLevel", level),
            ("textureWidth", device.texture_limit()),
            ("missingMultisampleFormat", q.missing_multisample_format.unwrap_or(0)),
            ("resourceHeapTier", q.resource_heap_tier),
            ("resourceBindingTier", q.resource_binding_tier),
            ("tiledResourcesTier", q.tiled_resources_tier),
            ("shaderModel", q.shader_model),
            ("waveMin", q.wave_lanes.unwrap_or_default()[0]),
            ("waveMax", q.wave_lanes.unwrap_or_default()[1]),
            ("conservativeRasterizationTier", q.conservative_rasterization_tier),
        ] {
            js_sys::Reflect::set(&report, &key.into(), &value.into())?;
        }
        for (key, ok) in [
            ("dimensions", q.dimensions),
            ("stages", q.stages),
            ("queries", q.queries),
            ("predication", q.predication),
            ("formats", q.formats),
            ("outputLogic", q.output_logic),
            ("forcedSampling", q.forced_sampling),
            ("uavAllStages", q.uav_all_stages),
            ("additionalTypedLoads", q.additional_typed_loads),
            ("minMaxFilter", q.min_max_filter),
            ("samplePositions", renderer.supports_color_sample_positions()),
            ("orderedViews", q.rasterizer_ordered_views),
        ] {
            js_sys::Reflect::set(&report, &key.into(), &ok.into())?;
        }
        Ok(report.into())
    }
}
