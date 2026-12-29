use super::*;

// Independent grants for creation, loss and caller-version probes.
struct ExplicitProfile {
    width: u32,
    logic: bool,
    folded: bool,
    waves: Option<[u32; 2]>,
    ordered: bool,
}
impl Renderer for ExplicitProfile {
    fn is_fallback_adapter(&self) -> Option<bool> {
        Some(false)
    }
    fn clear(&mut self, _: Clear<'_>) -> std::result::Result<(), RenderError> {
        unreachable!()
    }
    fn draw(&mut self, _: Draw<'_>) -> std::result::Result<(), RenderError> {
        unreachable!()
    }
    fn device_limits(&self) -> crate::graphics::DeviceLimits {
        crate::graphics::DeviceLimits {
            texture_2d: self.width,
            texture_3d: 2048,
            texture_array_layers: 2048,
            buffer_bytes: 128 << 20,
            streams: 32,
            stride: 2048,
            render_targets: 8,
            multisample_four: true,
        }
    }
    fn modern_texture_support(
        &self,
        _: crate::graphics::PixelFormat,
    ) -> crate::graphics::modern::TextureSupport {
        crate::graphics::modern::TextureSupport {
            texture_1d: true,
            texture_3d: true,
            shader_load: true,
            typed_uav_atomics: true,
            mip_autogen: true,
            render_target: true,
            blendable: true,
            depth_stencil: true,
            cpu_lockable: true,
            display: true,
            texture_2d: true,
            texture_cube: true,
            shader_sample: true,
            mip: true,
            typed_uav_load: true,
            typed_uav_store: true,
            sample_count_four: true,
            sample_count_eight: true,
            multisample_load: true,
            multisample_resolve: true,
            ..Default::default()
        }
    }
    fn timestamp_frequency(&self) -> Option<u64> {
        Some(1000000)
    }
    fn subgroup_range(&self) -> Option<[u32; 2]> {
        self.waves
    }
    fn supports_pixel_waves(&self) -> bool {
        self.waves.is_some()
    }
    fn supports_software_pixel_waves(&self) -> bool {
        true
    }
    fn tiled_resources_tier(&self) -> u32 {
        2
    }
    fn supports_min_max_filtering(&self) -> bool {
        true
    }
    fn d3d11_3_raster_capabilities(&self) -> crate::graphics::modern::RasterCapabilities {
        crate::graphics::modern::RasterCapabilities {
            typed_uav_load_additional_formats: true,
            conservative_rasterization_tier: 1,
            rasterizer_ordered_views: self.ordered,
            ..Default::default()
        }
    }
    fn sampled_atlas_extent(&self) -> u32 {
        self.width
    }
    fn supports_folded_atlas_planes(&self) -> bool {
        self.folded
    }
    fn supports_output_logic(&self) -> bool {
        self.logic
    }
    fn supports_modern_draw(&self) -> bool {
        true
    }
    fn supports_d3d11_compute_limits(&self) -> bool {
        true
    }
    fn supports_d3d11_resource_limits(&self) -> bool {
        true
    }
    fn supports_shader_buffer_views(&self) -> bool {
        true
    }
    fn supports_stream_output(&self) -> bool {
        true
    }
    fn supports_depth_shader_views(&self) -> bool {
        true
    }
    fn supports_texture_gather(&self) -> bool {
        true
    }
    fn supports_texture_comparison(&self) -> bool {
        true
    }
    fn supports_occlusion_predicates(&self) -> bool {
        true
    }
    fn supports_queue_completion(&self) -> bool {
        true
    }
    fn supports_counted_occlusion(&self) -> bool {
        true
    }
    fn supports_pipeline_statistics(&self) -> bool {
        true
    }
    fn supports_forced_sampling(&self) -> bool {
        true
    }
    fn supports_d3d11_1_unordered_access(&self) -> bool {
        true
    }
}

#[test]
fn feature_probes_follow_live_profiles_removal_and_recreation() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut h = Guest::new(width);
        let mut p = Process::new(factory());
        let mut renderer = ExplicitProfile {
            width: 8192,
            logic: true,
            folded: true,
            waves: None,
            ordered: false,
        };
        let iid = h.store(96, &Interface::Device12_8.iid());
        let out = h.base + 64;
        macro_rules! request {
            ($minimum:expr,$out:expr) => {{
                let frame = frame(&mut h, 800, &[0, $minimum, iid, $out], None);
                ready(p.invoke_export(&mut h, &mut renderer, Export::D3D12CreateDevice, frame))
                    .unwrap()
                    .value
            }};
        }
        let valid = Some([32, 64]);
        for (edge, logic, folded, waves, ordered, level) in [
            (8192, true, true, valid, true, 0),
            (16384, false, true, valid, true, 0xb000),
            (16384, true, false, valid, true, 0xb100),
            (16384, true, true, None, true, 0xb100),
            (16384, true, true, Some([0, 32]), true, 0xb100),
            (16384, true, true, Some([4, 256]), true, 0xb100),
            (16384, true, true, Some([64, 32]), true, 0xb100),
            (16384, true, true, Some([16, 48]), true, 0xb100),
            (16384, true, true, valid, false, 0xc000),
            (16384, true, true, valid, true, 0xc100),
        ] {
            renderer.waves = waves;
            renderer.ordered = ordered;
            renderer.width = edge;
            renderer.folded = folded;
            renderer.logic = logic;
            for minimum in [0xb000, 0xb100, 0xc000, 0xc100, 0xc200] {
                h.store(64, &[0; 8]);
                let probe = request!(minimum, 0);
                assert_eq!(memory::pointer(&h, out).unwrap(), 0);
                let created = request!(minimum, out);
                let device = memory::pointer(&h, out).unwrap();
                if minimum > level {
                    assert_eq!(probe, ReturnValue::HResult(Error::UNSUPPORTED.0));
                    assert_eq!(created, probe);
                    assert_eq!(device, 0);
                    continue;
                }
                assert_eq!(probe, ReturnValue::HResult(1));
                assert_eq!(created, ReturnValue::HResult(0));
                assert_ne!(device, 0);
                let n = memory::pointer_bytes(&h);
                let input = h.store(256, &5u32.to_le_bytes());
                let levels = h.store(
                    320,
                    [0xc200u32, 0xb100, 0xc100, 0xb000, 0xc000]
                        .map(u32::to_le_bytes)
                        .as_flattened(),
                );
                h.store(256 + n, &levels.to_le_bytes()[..n]);
                ready(p.invoke(
                    &mut h,
                    &mut renderer,
                    device,
                    13,
                    &[2, input, (3 * n) as u64],
                ))
                .unwrap();
                assert_eq!(memory::at_u32(&h.memory, 256 + 2 * n), level as u32);
                let options = h.store(384, &[0xcd; 60]);
                renderer.folded = !folded;
                ready(p.invoke(&mut h, &mut renderer, device, 13, &[0, options, 60])).unwrap();
                assert_eq!(memory::at_u32(&h.memory, 400), if folded { 2 } else { 1 });
                renderer.folded = folded;
                renderer.waves = None;
                let query = h.store(448, &[0xcd; 24]);
                ready(p.invoke(&mut h, &mut renderer, device, 13, &[8, query, 24])).unwrap();
                let expected = if waves == valid {
                    [1, 4, 64, 0, 1, 0]
                } else {
                    [0, 0, 0, 0, 1, 0]
                };
                assert_eq!(
                    [0, 4, 8, 12, 16, 20].map(|i| memory::at_u32(&h.memory, 448 + i)),
                    expected
                );
                for requested in [0x51u32, 0x60, 0x69] {
                    h.store(448, &requested.to_le_bytes());
                    ready(p.invoke(&mut h, &mut renderer, device, 13, &[7, query, 4])).unwrap();
                    assert_eq!(
                        memory::at_u32(&h.memory, 448),
                        requested.min(if waves == valid { 0x60 } else { 0x51 })
                    );
                }
                renderer.waves = waves;
                // A second live creation must share IUnknown identity and removal.
                assert_eq!(request!(minimum, out), ReturnValue::HResult(0));
                let peer = memory::pointer(&h, out).unwrap();
                let unknown = h.store(160, &Interface::Unknown.iid());
                let mut identities = [0; 2];
                for (index, handle) in [device, peer].into_iter().enumerate() {
                    ready(p.invoke(&mut h, &mut renderer, handle, 0, &[unknown, out])).unwrap();
                    identities[index] = memory::pointer(&h, out).unwrap();
                }
                assert_eq!(identities[0], identities[1]);
                for handle in identities {
                    ready(p.invoke(&mut h, &mut renderer, handle, 2, &[])).unwrap();
                }
                // The registered generation retains its original grant.
                renderer.logic = !logic;
                assert_eq!(
                    request!(0xb100, 0),
                    ReturnValue::HResult(if logic { 1 } else { Error::UNSUPPORTED.0 })
                );
                renderer.logic = logic;
                ready(p.invoke(&mut h, &mut renderer, device, 58, &[])).unwrap();
                h.store(64, &[0; 8]);
                assert_eq!(
                    ready(p.invoke(&mut h, &mut renderer, peer, 37, &[])),
                    Err(Error::DEVICE_REMOVED)
                );
                ready(p.invoke(&mut h, &mut renderer, peer, 2, &[])).unwrap();
                for output in [0, out] {
                    assert_eq!(
                        request!(minimum, output),
                        ReturnValue::HResult(Error::DEVICE_REMOVED.0)
                    );
                }
                assert_eq!(memory::pointer(&h, out).unwrap(), 0);
                assert_eq!(
                    ready(p.invoke(&mut h, &mut renderer, device, 2, &[])),
                    Ok(0)
                );
                assert_eq!(request!(minimum, 0), ReturnValue::HResult(1));
                assert_eq!(request!(minimum, out), ReturnValue::HResult(0));
                let replacement = memory::pointer(&h, out).unwrap();
                assert_eq!(
                    ready(p.invoke(&mut h, &mut renderer, replacement, 37, &[])),
                    Ok(0)
                );
                assert_eq!(
                    ready(p.invoke(&mut h, &mut renderer, replacement, 2, &[])),
                    Ok(0)
                );
            }
        }
    }
}

#[test]
fn agility_620_distinguishes_tier_probes_from_unavailable_driver_exchanges() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut h = Guest::new(width);
        let mut process = Process::new(factory());
        let out = h.base + 64;
        process.bind_d3d12_device(&mut h, &Backend, 0, out).unwrap();
        let dev = memory::pointer(&h, out).unwrap();
        let p = h.base + 128;
        let n = memory::pointer_bytes(&h);
        macro_rules! query {
            ($feature:expr,$len:expr) => {
                ready(process.invoke(&mut h, &mut Backend, dev, 13, &[$feature, p, $len as u64]))
            };
        }
        for (feature, len) in [
            (60, 4),
            (61, 288),
            (63, 4),
            (67, 4),
            (68, 8),
            (70, 8),
            (71, 12),
            (73, 4),
            (79, 4),
        ] {
            h.store(128, &[0xaa; 289]);
            assert_eq!(query!(feature, len - 1), Err(Error::INVALID_ARGUMENT));
            assert_eq!(h.memory[128..417], [0xaa; 289]);
            query!(feature, len).unwrap();
            assert!(h.memory[128..128 + len].iter().all(|&x| x == 0));
            assert_eq!(h.memory[128 + len], 0xaa);
        }
        query!(65, 16).unwrap();
        assert_eq!(
            h.memory[128..144],
            *[0u32, 0, 65535, 65535].map(u32::to_le_bytes).as_flattened()
        );
        for (feature, len, input) in [(59, 16, [0u32, 2]), (64, 12, [3, 29])] {
            let words = input.map(u32::to_le_bytes);
            h.store(128, &[0xff; 16]);
            h.store(128, words.as_flattened());
            query!(feature, len).unwrap();
            assert_eq!(&h.memory[128..136], words.as_flattened());
            assert!(h.memory[136..128 + len].iter().all(|&x| x == 0));
            h.store(132, &30u32.to_le_bytes());
            assert_eq!(query!(feature, len), Err(Error::INVALID_ARGUMENT));
        }
        h.store(128, &[0xaa; 24]);
        h.store(128, &0u64.to_le_bytes()[..n]);
        query!(55, n + 16).unwrap();
        assert_eq!(h.memory[128 + n..136 + n], [0xaa; 8]);
        assert_eq!(h.memory[136 + n..144 + n], [0; 8]);
        let desc = h.store(512, &[0; 80]);
        h.store(512, &3u32.to_le_bytes());
        h.store(544, &28u32.to_le_bytes());
        h.store(556, &4u32.to_le_bytes());
        h.store(128, &desc.to_le_bytes()[..n]);
        query!(55, n + 16).unwrap();
        assert_eq!(memory::pointer(&h, p).unwrap(), desc);
        assert_eq!(h.memory[128 + n..144 + n], [0; 16]);
        h.store(128, &[0xaa; 48]);
        h.store(128, &2u32.to_le_bytes());
        assert_eq!(query!(69, 16 + 4 * n), Err(Error::UNSUPPORTED));
        assert_eq!(h.memory[132..176], [0xaa; 44]);
    }
}

#[test]
fn device_queries_preserve_padding_and_report_only_qualified_contracts() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut h = Guest::new(width);
        let mut process = Process::new(factory());
        let out = h.base + 64;
        process.bind_d3d12_device(&mut h, &Backend, 0, out).unwrap();
        let dev = memory::pointer(&h, out).unwrap();
        let p = h.base + 128;
        macro_rules! query {
            ($feature:expr,$len:expr) => {
                ready(process.invoke(&mut h, &mut Backend, dev, 13, &[$feature, p, $len]))
            };
        }
        for (feature, len) in [(27, 12), (30, 20), (32, 8), (53, 16)] {
            h.store(128, &[0xa5; 24]);
            assert_eq!(query!(feature, len - 1), Err(Error::INVALID_ARGUMENT));
            assert_eq!(memory::read::<24>(&h, p).unwrap(), [0xa5; 24]);
            assert_eq!(query!(feature, len), Ok(0));
            let data = memory::read::<24>(&h, p).unwrap();
            assert!(data[..len as usize].iter().all(|&v| v == 0));
            assert_eq!(data[len as usize], 0xa5);
        }
        h.store(128, &0x69u32.to_le_bytes());
        assert_eq!(query!(7, 4), Err(Error::UNSUPPORTED));
        assert_eq!(memory::read::<4>(&h, p).unwrap(), 0x69u32.to_le_bytes());
        assert_eq!(query!(50, 4), Ok(0));
        assert_eq!(memory::read::<4>(&h, p).unwrap(), [0; 4]);
        h.store(128, &28u32.to_le_bytes());
        assert_eq!(query!(3, 12), Ok(0));
        let data = memory::read::<12>(&h, p).unwrap();
        assert_eq!(memory::at_u32(&data, 0), 28);
        assert_ne!(memory::at_u32(&data, 4) & 0x4000, 0);
        for (format, roles) in [
            (27u32, 0x10_0060),
            (90, 0x10_0060),
            (39, 0x10_1030),
            (70, 0),
        ] {
            h.store(128, &format.to_le_bytes());
            assert_eq!(query!(3, 12), Ok(0));
            let data = memory::read::<12>(&h, p).unwrap();
            assert_eq!(memory::at_u32(&data, 4), roles);
            assert_eq!(memory::at_u32(&data, 8), 0);
        }
        for (format, count) in [(27u32, 1), (39, 1), (44, 1), (46, 0), (70, 0)] {
            let words = [format, 4, 0, u32::MAX].map(u32::to_le_bytes);
            h.store(128, words.as_flattened());
            assert_eq!(query!(4, 16), Ok(0));
            assert_eq!(
                memory::at_u32(&memory::read::<16>(&h, p).unwrap(), 12),
                count
            );
        }
        for (dimension, supported) in [(2, 0), (3, 1), (4, 1)] {
            let words = [27u32, dimension, 1, 0, 0, 1, 1, u32::MAX].map(u32::to_le_bytes);
            h.store(128, words.as_flattened());
            assert_eq!(query!(51, 32), Ok(0));
            assert_eq!(
                memory::at_u32(&memory::read::<32>(&h, p).unwrap(), 28),
                supported
            );
        }
        h.store(128, &[45, 0, 0, 0, 0xa5, 0xa5, 0xa5, 0xa5]);
        assert_eq!(query!(5, 8), Ok(0));
        assert_eq!(memory::read::<4>(&h, p + 4).unwrap(), [2, 0xa5, 0xa5, 0xa5]);

        let bytes = memory::pointer_bytes(&h);
        let levels = h.store(208, &[0, 0xc2, 0, 0, 0, 0xb0, 0, 0]);
        h.store(128, &[0xa5; 24]);
        h.store(128, &2u32.to_le_bytes());
        h.store(128 + bytes, &levels.to_le_bytes()[..bytes]);
        let len = 3 * bytes as u64;
        assert_eq!(query!(2, len), Ok(0));
        let data = memory::read::<24>(&h, p).unwrap();
        assert_eq!(memory::at_u32(&data, bytes * 2), 0);
        assert_eq!(data[bytes * 2 + 4], 0xa5);
        h.store(208, &[0xff; 4]);
        assert_eq!(query!(2, len), Err(Error::INVALID_ARGUMENT));
        assert_eq!(memory::read::<24>(&h, p).unwrap(), data);
        assert_eq!(query!(u64::MAX, 4), Err(Error::INVALID_ARGUMENT));
    }
}

#[test]
fn copyable_footprints_keep_64_bit_offsets_and_exclude_final_padding() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut h = Guest::new(width);
        let mut process = Process::new(factory());
        let out = h.base + 64;
        process.bind_d3d12_device(&mut h, &Backend, 0, out).unwrap();
        let dev = memory::pointer(&h, out).unwrap();
        let desc = h.store(128, &[0; 56]);
        for (off, n) in [
            (0, 3u32),
            (16, 5),
            (24, 3),
            (28, 0x20001),
            (32, 28),
            (36, 1),
        ] {
            h.store(128 + off, &n.to_le_bytes());
        }
        let layouts = h.store(256, &[0xa5; 128]);
        let base = 1u64 << 40;
        let mut args = [
            desc,
            0,
            2,
            base,
            layouts,
            layouts + 64,
            layouts + 72,
            layouts + 88,
        ];
        assert_eq!(
            ready(process.invoke(&mut h, &mut Backend, dev, 38, &args)),
            Ok(0)
        );
        let bytes = memory::read::<96>(&h, layouts).unwrap();
        let wide =
            |offset: usize| u64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap());
        assert_eq!(
            [wide(0), wide(32), wide(72), wide(80), wide(88)],
            [base, base + 1024, 20, 8, 1032]
        );
        assert_eq!(memory::at_u32(&bytes, 24), 256);
        assert_eq!(&bytes[28..32], &[0xa5; 4]);
        assert_eq!(wide(64), 3 + (1 << 32));
        h.store(160, &27u32.to_le_bytes());
        ready(process.invoke(&mut h, &mut Backend, dev, 38, &args)).unwrap();
        let mut bytes = bytes;
        for start in [8, 40] {
            bytes[start..start + 4].copy_from_slice(&27u32.to_le_bytes());
        }
        assert_eq!(memory::read::<96>(&h, layouts).unwrap(), bytes);
        args[2] = 3;
        assert_eq!(
            ready(process.invoke(&mut h, &mut Backend, dev, 38, &args)),
            Ok(0)
        );
        assert_eq!(memory::read::<8>(&h, layouts + 88).unwrap(), [255; 8]);
        assert_eq!(memory::read::<88>(&h, layouts).unwrap(), bytes[..88]);
    }
}

#[test]
fn depth_stencil_footprints_cross_the_last_depth_mip_into_the_first_stencil_layer() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut h = Guest::new(width);
        let mut process = Process::new(factory());
        let out = h.base + 64;
        process.bind_d3d12_device(&mut h, &Backend, 0, out).unwrap();
        let dev = memory::pointer(&h, out).unwrap();
        let desc = h.store(128, &[0; 64]);
        let layout = h.base + 256;
        for (off, n) in [(0, 3u32), (16, 5), (24, 3), (28, 0x20002), (36, 1), (48, 2)] {
            h.store(128 + off, &n.to_le_bytes());
        }
        for (slot, format) in [(38, 19u32), (72, 20), (38, 44), (72, 45)] {
            h.store(160, &format.to_le_bytes());
            let args = [
                desc,
                3,
                2,
                1024,
                layout,
                layout + 64,
                layout + 72,
                layout + 88,
            ];
            ready(process.invoke(&mut h, &mut Backend, dev, slot, &args)).unwrap();
            let bytes = memory::read::<96>(&h, layout).unwrap();
            let wide = |at: usize| u64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
            let plane = |base: usize| [8, 12, 16, 20, 24].map(|i| memory::at_u32(&bytes, base + i));
            assert_eq!(plane(0), [39, 2, 1, 1, 512]);
            assert_eq!(plane(32), [60, 5, 3, 1, 512]);
            assert_eq!(
                [wide(0), wide(32), wide(72), wide(80), wide(88)],
                [1024, 1536, 8, 5, 1541]
            );
            assert_eq!(wide(64), 1 + (3 << 32));
        }
    }
}

#[test]
fn sdk_selection_and_query_version_are_independent_of_device_identity() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut h = Guest::new(width);
        let mut process = Process::new(factory());
        let output = h.base + 8;
        let class = h.store(
            32,
            &[
                202, 106, 218, 124, 62, 160, 200, 73, 148, 88, 3, 52, 210, 14, 7, 206,
            ],
        );
        let sdk_iid = h.store(48, &Interface::SdkConfiguration12_1.iid());
        let factory_iid = h.store(64, &Interface::DeviceFactory12.iid());
        let iid = h.store(80, &Interface::Device12_16.iid());
        let path = h.store(96, b"./\0");
        let data = h.base + 112;
        let f = frame(&mut h, 800, &[class, sdk_iid, output], None);
        let result =
            ready(process.invoke_export(&mut h, &mut Backend, Export::D3D12GetInterface, f))
                .unwrap();
        assert_eq!(result.value, ReturnValue::HResult(0));
        let sdk = memory::pointer(&h, output).unwrap();
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(process.invoke(&mut h, &mut Backend, $o, $s, $a))
            };
        }
        for version in [0, 612, 621, 722] {
            assert_eq!(call!(sdk, 3, &[version, path]), Err(Error::UNSUPPORTED));
        }
        assert_eq!(call!(sdk, 4, &[620, path, iid, output]), Err(NO_INTERFACE));
        assert_eq!(memory::pointer(&h, output).unwrap(), sdk);
        assert_eq!(call!(sdk, 3, &[620, path]), Ok(0));
        assert_eq!(call!(sdk, 4, &[618, path, factory_iid, output]), Ok(0));
        let old = memory::pointer(&h, output).unwrap();
        assert_eq!(call!(old, 9, &[0, 0xb000, iid, 0]), Err(NO_INTERFACE));
        process
            .bind_d3d12_device(&mut h, &Backend, 0, output)
            .unwrap();
        let dev = memory::pointer(&h, output).unwrap();
        call!(dev, 0, &[iid, output]).unwrap();
        let extended = memory::pointer(&h, output).unwrap();
        assert_eq!(
            h.interface(dev).unwrap().id,
            h.interface(extended).unwrap().id
        );
        let mut format = None;
        for version in [618, 620, 722, 619] {
            h.store(112, &[0xaa; 16]);
            h.store(112, &28u32.to_le_bytes());
            let f = frame(&mut h, 800, &[extended, 3, data, 12, version], None);
            let result = ready(process.invoke_frame(&mut h, &mut Backend, 103, f)).unwrap();
            assert_eq!(result.value, ReturnValue::HResult(0));
            if width == PointerWidth::Bits32 {
                assert_eq!(result.x86_stack_argument_bytes, 20);
            }
            let bytes = memory::read::<16>(&h, data).unwrap();
            assert_eq!(format.get_or_insert(bytes), &bytes);
            assert_ne!(memory::at_u32(&bytes, 4) & 0x4000, 0);
            assert_eq!(bytes[12..], [0xaa; 4]);
        }
        for (size, version) in [(16, 621), (16, 721), (12, 620)] {
            h.store(112, &[0xcc; 16]);
            assert_eq!(
                call!(extended, 103, &[53, data, size, version]),
                Err(Error::INVALID_ARGUMENT)
            );
            assert_eq!(memory::read::<16>(&h, data).unwrap(), [0xcc; 16]);
        }
    }
}

#[test]
fn old_runtime_limits_device_queries_until_its_last_child_is_released() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut h = Guest::new(width);
        let mut p = Process::new(factory());
        let mut renderer = ExplicitProfile {
            width: 16384,
            logic: true,
            folded: true,
            waves: Some([32, 64]),
            ordered: true,
        };
        let out = h.base + 8;
        let class = h.store(
            32,
            &[
                202, 106, 218, 124, 62, 160, 200, 73, 148, 88, 3, 52, 210, 14, 7, 206,
            ],
        );
        let configuration = h.store(48, &Interface::SdkConfiguration12_1.iid());
        let factory = h.store(64, &Interface::DeviceFactory12.iid());
        let v16 = h.store(80, &Interface::Device12_16.iid());
        let path = h.store(96, b"./\0");
        let base = h.store(112, &Interface::Device12.iid());
        let allocator = h.store(128, &Interface::CommandAllocator12.iid());
        let frame_args = frame(&mut h, 800, &[class, configuration, out], None);
        let result =
            ready(p.invoke_export(&mut h, &mut renderer, Export::D3D12GetInterface, frame_args))
                .unwrap();
        assert_eq!(result.value, ReturnValue::HResult(0));
        let sdk = memory::pointer(&h, out).unwrap();
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(p.invoke(&mut h, &mut renderer, $o, $s, $a))
            };
        }
        use Interface::*;
        let list = h.store(208, &GraphicsCommandList12.iid());
        for (version, device_iid, list_iid) in [
            (600, Device12_10, GraphicsCommandList12_7),
            (602, Device12_10, GraphicsCommandList12_7),
            (606, Device12_11, GraphicsCommandList12_8),
            (608, Device12_11, GraphicsCommandList12_9),
            (610, Device12_12, GraphicsCommandList12_9),
            (611, Device12_13, GraphicsCommandList12_9),
            (613, Device12_14, GraphicsCommandList12_10),
            (614, Device12_14, GraphicsCommandList12_10),
            (615, Device12_14, GraphicsCommandList12_10),
            (616, Device12_14, GraphicsCommandList12_10),
            (618, Device12_14, GraphicsCommandList12_10),
            (619, Device12_15, GraphicsCommandList12_10),
            (620, Device12_16, GraphicsCommandList12_12),
        ] {
            call!(sdk, 4, &[version, path, factory, out]).unwrap();
            let f = memory::pointer(&h, out).unwrap();
            call!(f, 9, &[0, 0xb000, base, out]).unwrap();
            let device = memory::pointer(&h, out).unwrap();
            assert_eq!(h.interface(device).unwrap().interface, device_iid);
            call!(device, 51, &[0, 0, 0, list, out]).unwrap();
            let commands = memory::pointer(&h, out).unwrap();
            assert_eq!(h.interface(commands).unwrap().interface, list_iid);
            call!(commands, 2, &[]).unwrap();
            call!(device, 2, &[]).unwrap();
            call!(f, 2, &[]).unwrap();
        }
        call!(sdk, 4, &[618, path, factory, out]).unwrap();
        let old = memory::pointer(&h, out).unwrap();
        call!(sdk, 4, &[620, path, factory, out]).unwrap();
        let current = memory::pointer(&h, out).unwrap();
        // A successful probe alone must not pin the old runtime.
        assert_eq!(call!(old, 9, &[0, 0xb000, base, 0]), Ok(1));
        assert_eq!(call!(current, 9, &[0, 0xb000, v16, 0]), Ok(1));
        call!(old, 9, &[0, 0xb000, base, out]).unwrap();
        let device = memory::pointer(&h, out).unwrap();
        assert_eq!(
            h.interface(device).unwrap().interface,
            Interface::Device12_14
        );
        assert_eq!(call!(device, 0, &[v16, out]), Err(NO_INTERFACE));
        assert_eq!(memory::pointer(&h, out).unwrap(), 0);
        let query = h.base + 192;
        assert_eq!(call!(device, 103, &[53, query, 16, 620]), Err(NO_INTERFACE));
        call!(current, 9, &[0, 0xb000, base, out]).unwrap();
        let same = memory::pointer(&h, out).unwrap();
        assert_eq!(h.interface(same), h.interface(device));
        assert_eq!(call!(same, 0, &[v16, out]), Err(NO_INTERFACE));
        let too_new = h.store(144, &Interface::Device12_15.iid());
        assert_eq!(call!(device, 0, &[too_new, out]), Err(NO_INTERFACE));
        let list10 = h.store(160, &Interface::GraphicsCommandList12_10.iid());
        let list11 = h.store(176, &Interface::GraphicsCommandList12_11.iid());
        assert_eq!(
            call!(device, 51, &[0, 0, 0, list11, out]),
            Err(NO_INTERFACE)
        );
        call!(device, 51, &[0, 0, 0, list10, out]).unwrap();
        let list = memory::pointer(&h, out).unwrap();
        assert_eq!(
            h.interface(list).unwrap().interface,
            Interface::GraphicsCommandList12_10
        );
        assert_eq!(call!(list, 0, &[list11, out]), Err(NO_INTERFACE));
        call!(list, 2, &[]).unwrap();
        call!(device, 9, &[0, allocator, out]).unwrap();
        let child = memory::pointer(&h, out).unwrap();
        call!(same, 2, &[]).unwrap();
        call!(device, 2, &[]).unwrap();
        for output in [0, out] {
            assert_eq!(
                call!(current, 9, &[0, 0xb000, v16, output]),
                Err(NO_INTERFACE)
            );
        }
        assert_eq!(call!(child, 7, &[v16, out]), Err(NO_INTERFACE));
        call!(child, 7, &[base, out]).unwrap();
        let retained = memory::pointer(&h, out).unwrap();
        assert_eq!(h.interface(retained), h.interface(device));
        call!(retained, 2, &[]).unwrap();
        call!(child, 2, &[]).unwrap();
        assert_eq!(call!(current, 9, &[0, 0xb000, v16, 0]), Ok(1));
        call!(current, 9, &[0, 0xb000, v16, out]).unwrap();
        let replacement = memory::pointer(&h, out).unwrap();
        assert_eq!(
            h.interface(replacement).unwrap().interface,
            Interface::Device12_16
        );
        for version in [618, 620] {
            let query = h.store(192, &[0xcc; 16]);
            call!(replacement, 103, &[53, query, 16, version]).unwrap();
            assert_eq!(memory::at_u32(&h.memory, 196), 10);
            h.store(192, &0x69u32.to_le_bytes());
            call!(replacement, 103, &[7, query, 4, version]).unwrap();
            assert_eq!(memory::at_u32(&h.memory, 192), 0x60);
            call!(replacement, 103, &[0, query, 60, version]).unwrap();
            assert_eq!(memory::at_u32(&h.memory, 208), 2);
        }
    }
}

#[test]
fn on12_creation_refuses_to_skip_requested_12_1_when_wrapper_only_supports_11() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut h = Guest::new(width);
        let mut p = Process::new(factory());
        let mut renderer = ExplicitProfile {
            width: 16384,
            logic: true,
            folded: true,
            waves: Some([32, 64]),
            ordered: true,
        };
        let iid = h.store(96, &Interface::Device12.iid());
        let out = h.base + 64;
        let f = frame(&mut h, 800, &[0, 0xc100, iid, out], None);
        let result =
            ready(p.invoke_export(&mut h, &mut renderer, Export::D3D12CreateDevice, f)).unwrap();
        assert_eq!(result.value, ReturnValue::HResult(0));
        let device = memory::pointer(&h, out).unwrap();
        let iid = h.store(96, &Interface::CommandQueue12.iid());
        let desc = h.store(128, &[0; 16]);
        ready(p.invoke(&mut h, &mut renderer, device, 8, &[desc, iid, out])).unwrap();
        for levels in [[0xc100u32, 0xb000], [0xb000, 0xc100]] {
            let choices = h.store(176, &levels.map(u32::to_le_bytes).concat());
            let outputs = h.store(200, &[0xcd; 24]);
            let f = frame(
                &mut h,
                800,
                &[
                    device,
                    0,
                    choices,
                    2,
                    out,
                    1,
                    0,
                    outputs,
                    outputs + 8,
                    outputs + 16,
                ],
                None,
            );
            let result =
                ready(p.invoke_export(&mut h, &mut renderer, Export::D3D11On12CreateDevice, f))
                    .unwrap();
            if levels[0] == 0xc100 {
                assert_eq!(result.value, ReturnValue::HResult(Error::UNSUPPORTED.0));
                assert_eq!(&h.memory[200..224], &[0xcd; 24]);
            } else {
                assert_eq!(result.value, ReturnValue::HResult(0));
                assert_eq!(memory::at_u32(&h.memory, 216), 0xb000);
                for offset in [0, 8] {
                    assert_ne!(memory::pointer(&h, outputs + offset).unwrap(), 0);
                }
            }
        }
    }
}

#[test]
fn d3d10_1_export_limits_shaders_and_samples_to_each_selected_level() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut h = Guest::new(width);
        let mut p = Process::new(factory());
        let mut renderer = ExplicitProfile {
            width: 16384,
            logic: true,
            folded: true,
            waves: Some([32, 64]),
            ordered: true,
        };
        let out = h.base + 64;
        let lod = crate::direct3d11::test_dxbc::lod_pixel_shader(0x41, 3);
        let shader = h.store(200, &lod);
        for level in [0x9100, 0x9200, 0x9300, 0xa000, 0xa100] {
            h.store(64, &[0; 8]);
            let f = frame(&mut h, 800, &[0, 0, 0, 0, level, 32, out], None);
            let result =
                ready(p.invoke_export(&mut h, &mut renderer, Export::D3D10CreateDevice1, f))
                    .unwrap();
            if level < 0xa000 {
                assert_eq!(result.value, ReturnValue::HResult(Error::UNSUPPORTED.0));
                assert_eq!(memory::pointer(&h, out).unwrap(), 0);
                // Exercise the profile projection in isolation. An injected
                // test device does not qualify any 9.x level for publication.
                use crate::direct3d11::{
                    FeatureLevel,
                    creation::{D3d10Profile, Profile},
                    queries::FormatSupport,
                };
                let mut profile = Profile::for_renderer(
                    &renderer,
                    FormatSupport::for_renderer(&renderer),
                    Some(FeatureLevel::try_from(level as u32).unwrap()),
                );
                profile.d3d10 = Some(D3d10Profile {
                    revision1: true,
                    stream_output_offsets: Default::default(),
                });
                let device =
                    Device::with_profile(factory().enum_adapter(0).unwrap(), &renderer, profile);
                p.output(&mut h, out, Object::Device(device), Interface::Unknown)
                    .unwrap();
            } else {
                assert_eq!(result.value, ReturnValue::HResult(0), "level {level:#x}");
            }
            let device = memory::pointer(&h, out).unwrap();
            assert_eq!(
                ready(p.invoke(&mut h, &mut renderer, device, 100, &[])),
                Ok(level)
            );
            let status = ready(p.invoke(
                &mut h,
                &mut renderer,
                device,
                82,
                &[shader, lod.len() as u64, out],
            ));
            if level == 0xa100 {
                assert_eq!(status, Ok(0));
            } else {
                assert_eq!(status, Err(Error::UNSUPPORTED));
                assert_eq!(memory::pointer(&h, out).unwrap(), device);
            }
            for (count, expected) in [(1, 1), (8, u32::from(level >= 0xa000)), (32, 0)] {
                ready(p.invoke(&mut h, &mut renderer, device, 91, &[28, count, out])).unwrap();
                assert_eq!(
                    memory::at_u32(&h.memory, 64),
                    expected,
                    "level {level:#x}, {count} samples"
                );
            }
        }
    }
}

pub(super) fn qualified_renderer() -> impl Renderer {
    ExplicitProfile {
        width: 16384,
        logic: true,
        folded: true,
        waves: Some([32, 64]),
        ordered: true,
    }
}

#[test]
fn options7_does_not_advertise_either_feedback_tier_on_a_12_1_device() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut h = Guest::new(width);
        let mut p = Process::new(factory());
        let mut renderer = ExplicitProfile {
            width: 16384,
            logic: true,
            folded: true,
            waves: Some([32, 64]),
            ordered: true,
        };
        let iid = h.store(96, &Interface::Device12_8.iid());
        let out = h.base + 64;
        let frame = frame(&mut h, 800, &[0, 0xc100, iid, out], None);
        assert_eq!(
            ready(p.invoke_export(&mut h, &mut renderer, Export::D3D12CreateDevice, frame))
                .unwrap()
                .value,
            ReturnValue::HResult(0)
        );
        let dev = memory::pointer(&h, out).unwrap();
        // SDK OPTIONS7 is output-only. Seeding either enum must neither
        // request that tier nor leave the caller with a stale capability.
        for tier in [90u32, 100] {
            let initial = [0xfeed, 10, tier, 0xbeef].map(u32::to_le_bytes);
            let options = h.store(256, initial.as_flattened()) + 4;
            for size in [0, 4, 7, 9, 12] {
                assert_eq!(
                    ready(p.invoke(&mut h, &mut renderer, dev, 13, &[32, options, size])),
                    Err(Error::INVALID_ARGUMENT)
                );
                assert_eq!(&h.memory[256..272], initial.as_flattened());
            }
            assert_eq!(
                ready(p.invoke(&mut h, &mut renderer, dev, 13, &[32, options, 8])),
                Ok(0)
            );
            assert_eq!(
                [256, 260, 264, 268].map(|at| memory::at_u32(&h.memory, at)),
                [0xfeed, 0, 0, 0xbeef]
            );
        }
    }
}
