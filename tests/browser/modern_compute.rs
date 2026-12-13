#[wasm_bindgen]
impl Probe {
    pub async fn verify_d3d11_compute(&mut self) -> Result<(), JsValue> {
        use ringdx::direct3d11::{
            BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, Device, MapMode,
        };

        let factory =
            ringdx::dxgi::Factory::new(vec![ringdx::dxgi::AdapterDesc::new(98)]).map_err(js)?;
        let device = Device::new(factory.enum_adapter(0).map_err(js)?, &self.renderer);
        let context = device.immediate_context();
        let shader = device
            .create_compute_shader(&modern_shader_bytes::compute_fill_shader())
            .map_err(js)?;
        let initial = [777u32; 16];
        let output = device
            .create_storage_buffer(
                BufferDesc {
                    byte_width: 64,
                    bind: BufferBind::UNORDERED_ACCESS,
                    usage: BufferUsage::Default,
                },
                BufferLayout::Structured { stride: 4 },
                Some(bytemuck::bytes_of(&initial)),
            )
            .map_err(js)?;
        let view = device
            .create_buffer_unordered_access_view(&output, 3..11)
            .map_err(js)?;
        context.set_compute_shader(Some(&shader)).map_err(js)?;
        context
            .set_compute_unordered_access_view(0, Some(&view))
            .map_err(js)?;
        for _ in 0..3 {
            context
                .dispatch(&mut self.renderer, [3, 1, 1])
                .map_err(js)?;
        }
        let mut expected = initial;
        for (id, value) in expected[3..11].iter_mut().enumerate() {
            *value = id as u32 + 7;
        }
        let expected_bytes = bytemuck::bytes_of(&expected);
        let dest = device
            .create_buffer(
                BufferDesc {
                    byte_width: 64,
                    bind: BufferBind(0),
                    usage: BufferUsage::Staging(CpuAccess::Read),
                },
                Some(&[0xa5; 64]),
            )
            .map_err(js)?;
        context
            .copy_buffer_region_with_renderer(&mut self.renderer, &dest, 2, &output, 1..63)
            .map_err(js)?;
        let map = context
            .map_buffer_with_renderer(&mut self.renderer, &dest, MapMode::Read)
            .await
            .map_err(js)?;
        let contents = map.bytes().unwrap();
        if contents[..2] != [0xa5, 0xa5] || contents[2..] != expected_bytes[1..63] {
            return Err(js(format!(
                "D3D11 compute UAV and unaligned copy differed: {contents:?}"
            )));
        }
        map.unmap().map_err(js)?;

        context
            .set_compute_unordered_access_view(0, None)
            .map_err(js)?;
        context
            .dispatch(&mut self.renderer, [3, 1, 1])
            .map_err(js)?;
        context
            .copy_buffer_with_renderer(&mut self.renderer, &dest, &output)
            .map_err(js)?;
        let map = context
            .map_buffer_with_renderer(&mut self.renderer, &dest, MapMode::Read)
            .await
            .map_err(js)?;
        if map.bytes().unwrap() != expected_bytes {
            return Err(js("D3D11 unbound UAV dispatch modified an earlier view"));
        }
        map.unmap().map_err(js)?;
        let mut deferred = device.create_deferred_context().map_err(js)?;
        deferred.set_compute_shader(Some(&shader)).map_err(js)?;
        deferred
            .set_compute_unordered_access_view(0, Some(&view))
            .map_err(js)?;
        deferred
            .update_buffer(&output, bytemuck::bytes_of(&initial))
            .map_err(js)?;
        deferred.dispatch([3, 1, 1]).map_err(js)?;
        let commands = deferred.finish_command_list().map_err(js)?;
        for restore in [true, false] {
            context
                .execute_command_list_with_state(&mut self.renderer, &commands, restore)
                .map_err(js)?;
            if context.compute_shader().is_some() != restore {
                return Err(js("Deferred compute affected the wrong context state"));
            }
            context
                .copy_buffer_with_renderer(&mut self.renderer, &dest, &output)
                .map_err(js)?;
            let map = context
                .map_buffer_with_renderer(&mut self.renderer, &dest, MapMode::Read)
                .await
                .map_err(js)?;
            if map.bytes().unwrap() != expected_bytes {
                return Err(js(
                    "Deferred copy and compute dispatch lost their recorded order",
                ));
            }
            map.unmap().map_err(js)?;
        }
        verify_gpu_index_draw(&mut self.renderer, &device, &output).await?;
        let shared = device
            .create_compute_shader(&modern_shader_bytes::compute_workgroup_exchange_shader())
            .map_err(js)?;
        context
            .update_buffer(&output, bytemuck::bytes_of(&initial))
            .map_err(js)?;
        context.set_compute_shader(Some(&shared)).map_err(js)?;
        context
            .set_compute_unordered_access_view(0, Some(&view))
            .map_err(js)?;
        context
            .dispatch(&mut self.renderer, [2, 1, 1])
            .map_err(js)?;
        context
            .copy_buffer_with_renderer(&mut self.renderer, &dest, &output)
            .map_err(js)?;
        let mapping = context
            .map_buffer_with_renderer(&mut self.renderer, &dest, MapMode::Read)
            .await
            .map_err(js)?;
        let mut exchanged = initial;
        exchanged[3..11].copy_from_slice(&[13, 14, 11, 12, 13, 14, 11, 12]);
        if mapping.bytes().unwrap() != bytemuck::bytes_of(&exchanged) {
            return Err(js(format!(
                "compute group-shared exchange differed: {:?}",
                mapping.bytes()
            )));
        }
        mapping.unmap().map_err(js)?;
        verify_gpu_uniform_draws(&mut self.renderer, &device).await?;
        verify_compute_atomics(&mut self.renderer, &device).await?;
        verify_compute_buffer_dimensions(&mut self.renderer, &device).await?;
        verify_packed_buffer_reads(&mut self.renderer, &device).await?;
        verify_normalized_buffer_reads(&mut self.renderer, &device).await?;
        verify_bit_operations(&mut self.renderer, &device).await?;
        verify_indirect_dispatch(&mut self.renderer, &device).await
    }
}

async fn verify_packed_buffer_reads(
    renderer: &mut Renderer,
    device: &ringdx::direct3d11::Device,
) -> Result<(), JsValue> {
    use ringdx::{
        direct3d11::{BufferBind, BufferDesc, BufferUsage, CpuAccess, MapMode, queries::FORMAT_BUFFER},
        graphics::TypedFormat,
    };

    let context = device.immediate_context();
    let shader = device
        .create_compute_shader(&modern_shader_bytes::compute_packed_buffer_shader())
        .map_err(js)?;
    context.set_compute_shader(Some(&shader)).map_err(js)?;
    for (slot, (format, bytes, range)) in (2..).zip([
        (TypedFormat::R8Sint, &[0x11, 0xf9, 0x07, 0x69, 0xfd][..], 1..5),
        (TypedFormat::Rg16Uint, bytemuck::cast_slice(&[1u16, 9, 11, 53, 60000, 2]), 1..3),
        (TypedFormat::R16Float, bytemuck::cast_slice(&[0x3c00u16, 0xb800, 0x3d00, 0x0001, 0x4000]), 1..4),
    ]) {
        if device.check_format_support(format as u32).map_err(js)? & FORMAT_BUFFER == 0 {
            return Err(js(format!("Packed buffer role missing: {format:?}")));
        }
        let buffer = device
            .create_buffer(
                BufferDesc {
                    byte_width: bytes.len() as u32,
                    bind: BufferBind::SHADER_RESOURCE,
                    usage: BufferUsage::Default,
                },
                Some(bytes),
            )
            .map_err(js)?;
        let view = device
            .create_typed_buffer_shader_resource_view(&buffer, format, range)
            .map_err(js)?;
        context.set_compute_shader_resource(slot, Some(&view)).map_err(js)?;
    }

    let guard = [777u32; 4];
    let records = [
        [(-7i32) as u32, 0, 0, 1],
        [(-3i32) as u32, 0, 0, 1],
        [0, 0, 0, 1],
        [60000, 2, 0, 1],
        [(-0.5f32).to_bits(), 0, 0, 1.0f32.to_bits()],
        [0x3380_0000, 0, 0, 1.0f32.to_bits()],
        [0, 0, 0, 1.0f32.to_bits()],
        [4; 4],
        [2; 4],
        [3; 4],
    ];
    let initial = [guard; 12];
    let desc = BufferDesc {
        byte_width: size_of_val(&initial) as u32,
        bind: BufferBind::UNORDERED_ACCESS,
        usage: BufferUsage::Default,
    };
    let output = device.create_buffer(desc, Some(bytemuck::bytes_of(&initial))).map_err(js)?;
    let view = device
        .create_typed_buffer_unordered_access_view(&output, TypedFormat::Rgba32Uint, 1..11)
        .map_err(js)?;
    let staging = device
        .create_buffer(
            BufferDesc { bind: BufferBind(0), usage: BufferUsage::Staging(CpuAccess::Read), ..desc },
            None,
        )
        .map_err(js)?;
    context.set_compute_unordered_access_view(0, Some(&view)).map_err(js)?;

    for bound in [true, false] {
        if !bound {
            for slot in 2..5 {
                context.set_compute_shader_resource(slot, None).map_err(js)?;
            }
        }
        context.dispatch(renderer, [1, 1, 1]).map_err(js)?;
        context.copy_buffer_with_renderer(renderer, &staging, &output).map_err(js)?;
        let map = context.map_buffer_with_renderer(renderer, &staging, MapMode::Read).await.map_err(js)?;
        let mut expected = initial;
        expected[1..11].copy_from_slice(if bound { &records } else { &[[0; 4]; 10] });
        if map.bytes().unwrap() != bytemuck::bytes_of(&expected) {
            return Err(js(format!("Packed buffer bytes differ with views bound={bound}: {:?}", map.bytes())));
        }
        map.unmap().map_err(js)?;
    }
    Ok(())
}

async fn verify_normalized_buffer_reads(
    renderer: &mut Renderer,
    device: &ringdx::direct3d11::Device,
) -> Result<(), JsValue> {
    use ringdx::{
        direct3d11::{BufferBind, BufferDesc, BufferUsage, CpuAccess, MapMode, queries::FORMAT_BUFFER},
        graphics::TypedFormat as F,
    };

    let context = device.immediate_context();
    let scalars = [0x5555, 0x4444].map(modern_shader_bytes::compute_buffer_texel_shader);
    let formats = [
        device.create_compute_shader(&scalars[0]).map_err(js)?,
        device.create_compute_shader(&scalars[1]).map_err(js)?,
    ];
    let out_desc = BufferDesc {
        byte_width: 48, bind: BufferBind::UNORDERED_ACCESS, usage: BufferUsage::Default,
    };
    let output = device.create_buffer(out_desc, None).map_err(js)?;
    let view = device.create_typed_buffer_unordered_access_view(&output, F::Rgba32Uint, 0..3).map_err(js)?;
    let staging = device.create_buffer(BufferDesc {
        bind: BufferBind(0), usage: BufferUsage::Staging(CpuAccess::Read), ..out_desc
    }, None).map_err(js)?;
    context.set_compute_unordered_access_view(0, Some(&view)).map_err(js)?;

    let bgra = [101, 137, 203, 239];
    let packed10 = 33u32 | 1023 << 10 | 512 << 20 | 2 << 30;
    let packed11 = (15u32 << 6) | ((15 << 6) + 32) << 11 | 1 << 22;
    let to_float = |value: [f32; 4]| value.map(f32::to_bits);
    let unit1 = 1.0f32.to_bits();
    let cases: [(F, &[u8], [u32; 4]); 17] = [
        (F::R16Unorm, &32768u16.to_le_bytes(), to_float([32768. / 65535., 0., 0., 1.])),
        (F::Rg16Unorm, bytemuck::bytes_of(&[3u16, 65534]), to_float([3. / 65535., 65534. / 65535., 0., 1.])),
        (F::Rgba16Unorm, bytemuck::bytes_of(&[1u16, 32767, 32768, 65535]), to_float([1. / 65535., 32767. / 65535., 32768. / 65535., 1.])),
        (F::R16Snorm, &i16::MIN.to_le_bytes(), to_float([-1., 0., 0., 1.])),
        (F::Rg16Snorm, bytemuck::bytes_of(&[-123i16, 123]), to_float([-123. / 32767., 123. / 32767., 0., 1.])),
        (F::Rgba16Snorm, bytemuck::bytes_of(&[i16::MIN, -1, 123, i16::MAX]), to_float([-1., -1. / 32767., 123. / 32767., 1.])),
        (F::R8Unorm, &[101], to_float([101. / 255., 0., 0., 1.])),
        (F::Rg8Unorm, &[101, 137], to_float([101. / 255., 137. / 255., 0., 1.])),
        (F::Rgba8Unorm, &bgra, to_float([101. / 255., 137. / 255., 203. / 255., 239. / 255.])),
        (F::R8Snorm, &[128], to_float([-1., 0., 0., 1.])),
        (F::Rg8Snorm, &[129, 252], to_float([-1., -4. / 127., 0., 1.])),
        (F::Rgba8Snorm, &[128, 129, 252, 127], to_float([-1., -1., -4. / 127., 1.])),
        (F::Bgra8Unorm, &bgra, to_float([203. / 255., 137. / 255., 101. / 255., 239. / 255.])),
        (F::Bgrx8Unorm, &bgra, to_float([203. / 255., 137. / 255., 101. / 255., 1.])),
        (F::Rgb10A2Unorm, &packed10.to_le_bytes(), to_float([33. / 1023., 1., 512. / 1023., 2. / 3.])),
        (F::Rgb10A2Uint, &packed10.to_le_bytes(), [33, 1023, 512, 2]),
        (F::Rg11B10Float, &packed11.to_le_bytes(), [1.0f32.to_bits(), 1.5f32.to_bits(), 0x3600_0000, unit1]),
    ];
    for (format, texel, expected) in cases {
        let size = texel.len();
        let mut memory = [0x99; 24];
        memory[size..2 * size].copy_from_slice(texel);
        let source = device.create_buffer(BufferDesc {
            byte_width: (size * 3) as u32, bind: BufferBind::SHADER_RESOURCE, usage: BufferUsage::Default,
        }, Some(&memory[..size * 3])).map_err(js)?;
        let view = device.create_typed_buffer_shader_resource_view(&source, format, 1..2).map_err(js)?;
        if device.check_format_support(format as u32).map_err(js)? & FORMAT_BUFFER == 0 {
            return Err(js(format!("Normalized buffer format missing: {format:?}")));
        }
        context.set_compute_shader_resource(4, Some(&view)).map_err(js)?;
        context.set_compute_shader(Some(&formats[usize::from(format.is_integer())])).map_err(js)?;
        context.dispatch(renderer, [1, 1, 1]).map_err(js)?;
        context.copy_buffer_with_renderer(renderer, &staging, &output).map_err(js)?;
        let map = context.map_buffer_with_renderer(renderer, &staging, MapMode::Read).await.map_err(js)?;
        let oob_alpha = if format.lacks_alpha() { unit1 } else { 0 };
        let expected = [expected, [0, 0, 0, oob_alpha], [1; 4]];
        if map.bytes().unwrap() != bytemuck::bytes_of(&expected) {
            return Err(js(format!("Normalized buffer {format:?}: {:?}", map.bytes())));
        }
        map.unmap().map_err(js)?;
    }
    Ok(())
}

async fn verify_compute_buffer_dimensions(
    renderer: &mut Renderer,
    device: &ringdx::direct3d11::Device,
) -> Result<(), JsValue> {
    use ringdx::{
        direct3d11::{
            BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, MapMode,
            queries::FORMAT_BUFFER,
        },
        graphics::TypedFormat,
    };

    for format in [0, TypedFormat::Rgba32Uint as u32] {
        if device.check_format_support(format).map_err(js)? & FORMAT_BUFFER == 0 {
            return Err(js(format!(
                "Executing buffer format {format} was missing its query role"
            )));
        }
    }

    let desc = BufferDesc {
        byte_width: 96,
        bind: BufferBind::SHADER_RESOURCE,
        usage: BufferUsage::Default,
    };
    let raw = device
        .create_storage_buffer(desc, BufferLayout::Raw, None)
        .map_err(js)?;
    let structured = device
        .create_storage_buffer(desc, BufferLayout::Structured { stride: 12 }, None)
        .map_err(js)?;
    let typed = device.create_buffer(desc, None).map_err(js)?;
    let views = [
        device
            .create_buffer_shader_resource_view(&raw, 4..7)
            .map_err(js)?,
        device
            .create_buffer_shader_resource_view(&structured, 1..4)
            .map_err(js)?,
        device
            .create_typed_buffer_shader_resource_view(&typed, TypedFormat::Rgba32Uint, 2..4)
            .map_err(js)?,
    ];
    let guard = [[777u32; 4]; 6];
    let output = device
        .create_buffer(
            BufferDesc {
                bind: BufferBind::UNORDERED_ACCESS,
                ..desc
            },
            Some(bytemuck::bytes_of(&guard)),
        )
        .map_err(js)?;
    let output_view = device
        .create_typed_buffer_unordered_access_view(&output, TypedFormat::Rgba32Uint, 1..5)
        .map_err(js)?;
    let staging = device
        .create_buffer(
            BufferDesc {
                bind: BufferBind(0),
                usage: BufferUsage::Staging(CpuAccess::Read),
                ..desc
            },
            None,
        )
        .map_err(js)?;
    let shader = device
        .create_compute_shader(&modern_shader_bytes::compute_buffer_dimensions_shader())
        .map_err(js)?;
    let context = device.immediate_context();
    context.set_compute_shader(Some(&shader)).map_err(js)?;
    context
        .set_compute_unordered_access_view(0, Some(&output_view))
        .map_err(js)?;
    for (bound, raw_count, mixed_counts) in [(true, 12, [3, 2, 4, 12]), (false, 0, [0, 0, 4, 0])] {
        for (slot, view) in (2..).zip(&views) {
            context
                .set_compute_shader_resource(slot, bound.then_some(view))
                .map_err(js)?;
        }
        context.dispatch(renderer, [1, 1, 1]).map_err(js)?;
        context
            .copy_buffer_with_renderer(renderer, &staging, &output)
            .map_err(js)?;
        let read = context
            .map_buffer_with_renderer(renderer, &staging, MapMode::Read)
            .await
            .map_err(js)?;
        let mut expected = guard;
        expected[1] = [raw_count; 4];
        expected[2] = mixed_counts;
        if read.bytes().unwrap() != bytemuck::bytes_of(&expected) {
            return Err(js(format!(
                "buffer dimensions with SRVs bound={bound}: {:?}",
                read.bytes()
            )));
        }
        read.unmap().map_err(js)?;
    }
    Ok(())
}

async fn verify_bit_operations(
    renderer: &mut Renderer,
    device: &ringdx::direct3d11::Device,
) -> Result<(), JsValue> {
    use ringdx::direct3d11::{
        BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, MapMode,
    };

    // D3D11.3 Functional Spec §22.11.5 counts firstbit_hi/shi from
    // the MSB. The final two rows also execute the HLSL index conversion.
    let expected: [[u32; 4]; 21] = [
        [0, 1, 2, 32],
        [u32::MAX, 3, 0, 0],
        [u32::MAX, 28, 27, 0],
        [u32::MAX, 3, 1, u32::MAX],
        [0, 8, 17, u32::MAX],
        [0, 9, 3, 1],
        [0, 0xffff_fff9, u32::MAX, u32::MAX],
        [0xa5a5_a5a5, 0xa5a5_a505, 0x25a5_a5a5, 0xa5a5_a585],
        [0x3c00, 0x7bff, 0x8001, 0x7c00],
        [0x3f80_0000, 0x477f_e000, 0xb380_0000, 0x8000_0000],
        [u32::MAX, u32::MAX, 0, 2],
        [0, u32::MAX, 0, 1],
        [0, 5, 2, 10],
        [1, 0, 0, 0],
        [0xffff_fffe, 5, 0xffff_fffe, 4],
        [0, 0, 1, 0],
        [1, 5, 2, 7],
        [1, 0, 0, 3],
        [1, 0xffff_fffb, 0, 0xffff_fff9],
        [u32::MAX, 28, 31, 31],
        [u32::MAX, 28, 30, u32::MAX],
    ];
    let desc = BufferDesc {
        byte_width: size_of_val(&expected) as u32,
        bind: BufferBind::UNORDERED_ACCESS,
        usage: BufferUsage::Default,
    };
    let storage = device
        .create_storage_buffer(desc, BufferLayout::Structured { stride: 16 }, None)
        .map_err(js)?;
    let view = device
        .create_buffer_unordered_access_view(&storage, 0..expected.len() as u32)
        .map_err(js)?;
    let staging = device
        .create_buffer(
            BufferDesc {
                usage: BufferUsage::Staging(CpuAccess::Read),
                bind: BufferBind(0),
                ..desc
            },
            None,
        )
        .map_err(js)?;
    let shader = device
        .create_compute_shader(&modern_shader_bytes::compute_bit_operations_shader())
        .map_err(js)?;
    let context = device.immediate_context();
    context.set_compute_shader(Some(&shader)).map_err(js)?;
    context
        .set_compute_unordered_access_view(0, Some(&view))
        .map_err(js)?;
    context.dispatch(renderer, [1, 1, 1]).map_err(js)?;
    context
        .copy_buffer_with_renderer(renderer, &staging, &storage)
        .map_err(js)?;
    let read = context
        .map_buffer_with_renderer(renderer, &staging, MapMode::Read)
        .await
        .map_err(js)?;
    let actual: &[u8] = read.bytes().unwrap();
    for (section, (bytes, expected)) in actual.chunks_exact(16).zip(expected).enumerate() {
        if bytes != bytemuck::bytes_of(&expected) {
            return Err(js(format!(
                "compute bit operation {section} differed: {bytes:?}"
            )));
        }
    }
    read.unmap().map_err(js)
}

async fn verify_compute_atomics(
    renderer: &mut Renderer,
    device: &ringdx::direct3d11::Device,
) -> Result<(), JsValue> {
    use ringdx::direct3d11::{
        BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, MapMode,
    };

    let context = device.immediate_context();
    let initial = [5u32, 0xffff_fff9, 4, 0];
    let desc = BufferDesc {
        byte_width: 16,
        bind: BufferBind::UNORDERED_ACCESS,
        usage: BufferUsage::Default,
    };
    let storage = device
        .create_storage_buffer(
            desc,
            BufferLayout::Structured { stride: 16 },
            Some(bytemuck::bytes_of(&initial)),
        )
        .map_err(js)?;
    let view = device
        .create_buffer_unordered_access_view(&storage, 0..1)
        .map_err(js)?;
    let shader = device
        .create_compute_shader(&modern_shader_bytes::compute_structured_atomic_shader())
        .map_err(js)?;
    let staging = device
        .create_buffer(
            BufferDesc {
                usage: BufferUsage::Staging(CpuAccess::Read),
                bind: BufferBind(0),
                ..desc
            },
            None,
        )
        .map_err(js)?;
    context.set_compute_shader(Some(&shader)).map_err(js)?;
    context
        .set_compute_unordered_access_view(0, Some(&view))
        .map_err(js)?;
    context.dispatch(renderer, [1, 1, 1]).map_err(js)?;
    context
        .copy_buffer_with_renderer(renderer, &staging, &storage)
        .map_err(js)?;
    let map = context
        .map_buffer_with_renderer(renderer, &staging, MapMode::Read)
        .await
        .map_err(js)?;
    let expected = [8u32, 0xffff_fff8, 9, 0xffff_fff9];
    if map.bytes().unwrap() != bytemuck::bytes_of(&expected) {
        return Err(js(format!(
            "compute atomic results differed: {:?}",
            map.bytes()
        )));
    }
    map.unmap().map_err(js)
}

async fn verify_indirect_dispatch(
    renderer: &mut Renderer,
    device: &ringdx::direct3d11::Device,
) -> Result<(), JsValue> {
    use ringdx::direct3d11::{
        BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, MapMode,
    };

    let context = device.immediate_context();
    let layout = BufferLayout::Structured { stride: 4 };
    let desc = BufferDesc {
        byte_width: 64,
        bind: BufferBind::UNORDERED_ACCESS,
        usage: BufferUsage::Default,
    };
    let mut initial = [99u32; 16];
    initial[1..4].copy_from_slice(&[0, 1, 1]);
    let args = device
        .create_indirect_buffer(desc, Some(layout), Some(bytemuck::bytes_of(&initial)))
        .map_err(js)?;
    let output = device
        .create_storage_buffer(desc, layout, Some(bytemuck::bytes_of(&initial)))
        .map_err(js)?;
    let update_args = device
        .create_buffer_unordered_access_view(&args, 1..2)
        .map_err(js)?;
    let write_alias = device
        .create_buffer_unordered_access_view(&args, 4..13)
        .map_err(js)?;
    let write_output = device
        .create_buffer_unordered_access_view(&output, 4..13)
        .map_err(js)?;
    let produce = device
        .create_compute_shader(&modern_shader_bytes::compute_fill_shader_from(2))
        .map_err(js)?;
    let consume = device
        .create_compute_shader(&modern_shader_bytes::compute_fill_shader())
        .map_err(js)?;
    let staging_desc = BufferDesc {
        byte_width: 64,
        bind: BufferBind(0),
        usage: BufferUsage::Staging(CpuAccess::Read),
    };

    let mut deferred = device.create_deferred_context().map_err(js)?;
    deferred.set_compute_shader(Some(&produce)).map_err(js)?;
    deferred
        .set_compute_unordered_access_view(0, Some(&update_args))
        .map_err(js)?;
    deferred.dispatch([1, 1, 1]).map_err(js)?;
    deferred.set_compute_shader(Some(&consume)).map_err(js)?;
    deferred
        .set_compute_unordered_access_view(0, Some(&write_output))
        .map_err(js)?;
    if deferred.dispatch_indirect(&args, 2) != Err(ringdx::direct3d11::Error::INVALID_ARGUMENT)
        || deferred.dispatch_indirect(&output, 4)
            != Err(ringdx::direct3d11::Error::INVALID_ARGUMENT)
    {
        return Err(js("indirect dispatch accepted invalid arguments"));
    }
    deferred.dispatch_indirect(&args, 4).map_err(js)?;
    deferred
        .set_compute_unordered_access_view(0, Some(&write_alias))
        .map_err(js)?;
    deferred.dispatch_indirect(&args, 4).map_err(js)?;
    let list = deferred.finish_command_list().map_err(js)?;
    let reads = renderer.statistics().readbacks;
    context.execute_command_list(renderer, &list).map_err(js)?;

    let dest = device.create_buffer(staging_desc, None).map_err(js)?;
    for (buffer, changed_args) in [(&output, false), (&args, true)] {
        context
            .copy_buffer_with_renderer(renderer, &dest, buffer)
            .map_err(js)?;
        if renderer.statistics().readbacks != reads + u64::from(changed_args) {
            return Err(js("indirect dispatch performed an intermediate readback"));
        }
        let map = context
            .map_buffer_with_renderer(renderer, &dest, MapMode::Read)
            .await
            .map_err(js)?;
        let mut expected = initial;
        expected[1] = if changed_args { 2 } else { 0 };
        for (id, word) in expected[4..12].iter_mut().enumerate() {
            *word = 7 + id as u32;
        }
        if map.bytes().unwrap() != bytemuck::bytes_of(&expected) {
            return Err(js(format!(
                "indirect dispatch returned unexpected output: {:?}",
                map.bytes()
            )));
        }
        map.unmap().map_err(js)?;
    }
    Ok(())
}

async fn verify_gpu_index_draw(
    renderer: &mut Renderer,
    device: &ringdx::direct3d11::Device,
    gpu_output: &ringdx::direct3d11::Buffer,
) -> Result<(), JsValue> {
    use ringdx::{
        direct3d11::{
            BufferBind, BufferDesc, BufferUsage, CpuAccess, InputElement, MapMode, Texture2DDesc,
            TextureBind, TextureUsage,
        },
        graphics::{
            Cull, PixelFormat,
            modern::{VertexFormat, Viewport},
            programmable::{Assembly, IndexWidth},
        },
    };

    let context = device.immediate_context();
    let index = device
        .create_buffer(
            BufferDesc {
                byte_width: 64,
                bind: BufferBind::INDEX,
                usage: BufferUsage::Default,
            },
            None,
        )
        .map_err(js)?;
    context
        .copy_buffer_with_renderer(renderer, &index, gpu_output)
        .map_err(js)?;

    let vertices: [[f32; 8]; 3] = [
        [-1., 1., 0., 1., 1., 0., 0., 1.],
        [3., 1., 0., 1., 1., 0., 0., 1.],
        [-1., -3., 0., 1., 1., 0., 0., 1.],
    ];
    let vertex = device
        .create_buffer(
            BufferDesc {
                byte_width: size_of_val(&vertices) as u32,
                bind: BufferBind::VERTEX,
                usage: BufferUsage::Immutable,
            },
            Some(bytemuck::bytes_of(&vertices)),
        )
        .map_err(js)?;
    let vs = device
        .create_vertex_shader(&modern_shader_bytes::vertex_shader())
        .map_err(js)?;
    let ps = device
        .create_pixel_shader(&modern_shader_bytes::pixel_shader())
        .map_err(js)?;
    let attribute = |semantic, offset| InputElement {
        semantic,
        semantic_index: 0,
        format: VertexFormat::Float4,
        slot: 0,
        offset,
        per_instance: false,
    };
    let layout = device
        .create_input_layout(&[attribute("POSITION", 0), attribute("COLOR", 16)], &vs)
        .map_err(js)?;
    let desc = Texture2DDesc {
        width: 2,
        height: 2,
        mip_levels: 1,
        format: PixelFormat::Abgr8888,
        bind: TextureBind::RENDER_TARGET,
        usage: TextureUsage::Default,
    };
    let output = device.create_texture_2d(desc, None).map_err(js)?;
    let readback = device
        .create_texture_2d(
            Texture2DDesc {
                bind: TextureBind(0),
                usage: TextureUsage::Staging(CpuAccess::Read),
                ..desc
            },
            None,
        )
        .map_err(js)?;
    let target = device.create_render_target_view(&output).map_err(js)?;
    context.set_render_target(Some(&target)).map_err(js)?;
    context.set_vertex_shader(Some(&vs)).map_err(js)?;
    context.set_pixel_shader(Some(&ps)).map_err(js)?;
    context.set_input_layout(Some(&layout)).map_err(js)?;
    context
        .set_vertex_buffer(0, Some(&vertex), 32, 0)
        .map_err(js)?;
    context
        .set_index_buffer(Some(&index), IndexWidth::U32, 0)
        .map_err(js)?;
    context.set_cull_mode(Cull::None).map_err(js)?;
    context
        .set_topology(Some(Assembly::Triangles))
        .map_err(js)?;
    context
        .set_viewport(Some(Viewport {
            x: 0.,
            y: 0.,
            width: 2.,
            height: 2.,
            near: 0.,
            far: 1.,
        }))
        .map_err(js)?;
    context
        .clear_render_target_view(renderer, &target, [0., 0., 1., 1.])
        .map_err(js)?;
    let readbacks = renderer.statistics().readbacks;
    context.draw_indexed(renderer, 3, 3, -7).map_err(js)?;
    context
        .copy_texture_2d(renderer, &readback, &output)
        .map_err(js)?;
    if renderer.statistics().readbacks != readbacks {
        return Err(js("D3D11 drawing read compute indices back to the CPU"));
    }
    let map = context
        .map_texture_2d(renderer, &readback, 0, 0, MapMode::Read)
        .await
        .map_err(js)?;
    if map.bytes().unwrap()[..4] != [128, 0, 0, 255] {
        return Err(js(
            "D3D11 compute-written indices did not drive the graphics draw",
        ));
    }
    map.unmap().map_err(js)
}

async fn verify_gpu_uniform_draws(
    renderer: &mut Renderer,
    device: &ringdx::direct3d11::Device,
) -> Result<(), JsValue> {
    use ringdx::{
        direct3d11::{
            BufferBind, BufferDesc, BufferLayout, BufferUsage, CpuAccess, InputElement, MapMode,
            Texture2DDesc, TextureBind, TextureUsage,
        },
        graphics::{
            Cull,
            modern::{VertexFormat, Viewport},
            programmable::Assembly,
        },
        shaders::ShaderStage,
    };

    let context = device.immediate_context();
    let uniform = BufferDesc {
        byte_width: 16,
        bind: BufferBind::CONSTANT,
        usage: BufferUsage::Default,
    };
    let uniform = device.create_buffer(uniform, None).map_err(js)?;
    let output = device
        .create_storage_buffer(
            BufferDesc {
                byte_width: 16,
                bind: BufferBind::UNORDERED_ACCESS,
                usage: BufferUsage::Default,
            },
            BufferLayout::Structured { stride: 4 },
            None,
        )
        .map_err(js)?;
    let uav = device
        .create_buffer_unordered_access_view(&output, 0..4)
        .map_err(js)?;
    context
        .set_compute_unordered_access_view(0, Some(&uav))
        .map_err(js)?;
    context
        .set_constant_buffer(ShaderStage::Pixel, 1, Some(&uniform))
        .map_err(js)?;

    let vertices: [[f32; 8]; 3] = [
        [-1., 1., 0., 1., 1., 0., 0., 1.],
        [3., 1., 0., 1., 1., 0., 0., 1.],
        [-1., -3., 0., 1., 1., 0., 0., 1.],
    ];
    let vertex = device
        .create_buffer(
            BufferDesc {
                byte_width: size_of_val(&vertices) as u32,
                bind: BufferBind::VERTEX,
                usage: BufferUsage::Immutable,
            },
            Some(bytemuck::bytes_of(&vertices)),
        )
        .map_err(js)?;
    let vs = device
        .create_vertex_shader(&modern_shader_bytes::vertex_shader())
        .map_err(js)?;
    let padded = device
        .create_pixel_shader(&modern_shader_bytes::padded_constant_pixel_shader())
        .map_err(js)?;
    let direct = device
        .create_pixel_shader(&modern_shader_bytes::constant_pixel_shader())
        .map_err(js)?;
    let attribute = |semantic, offset| InputElement {
        semantic,
        semantic_index: 0,
        format: VertexFormat::Float4,
        slot: 0,
        offset,
        per_instance: false,
    };
    let layout = device
        .create_input_layout(&[attribute("POSITION", 0), attribute("COLOR", 16)], &vs)
        .map_err(js)?;
    context.set_vertex_shader(Some(&vs)).map_err(js)?;
    context.set_input_layout(Some(&layout)).map_err(js)?;
    context
        .set_vertex_buffer(0, Some(&vertex), 32, 0)
        .map_err(js)?;
    context.set_cull_mode(Cull::None).map_err(js)?;
    context
        .set_topology(Some(Assembly::Triangles))
        .map_err(js)?;
    context
        .set_viewport(Some(Viewport {
            x: 0.,
            y: 0.,
            width: 2.,
            height: 2.,
            near: 0.,
            far: 1.,
        }))
        .map_err(js)?;

    let desc = Texture2DDesc {
        width: 2,
        height: 2,
        mip_levels: 1,
        format: PixelFormat::Abgr8888,
        bind: TextureBind::RENDER_TARGET,
        usage: TextureUsage::Default,
    };
    let mut targets = Vec::new();
    for (value, channel, pixel) in [
        (0.25f32, 64, &padded),
        (0.5f32, 128, &padded),
        (1.0f32, 255, &direct),
    ] {
        context.set_pixel_shader(Some(pixel)).map_err(js)?;
        let shader = device
            .create_compute_shader(&modern_shader_bytes::compute_fill_shader_from(
                value.to_bits(),
            ))
            .map_err(js)?;
        context.set_compute_shader(Some(&shader)).map_err(js)?;
        context.dispatch(renderer, [1, 1, 1]).map_err(js)?;
        context
            .copy_buffer_with_renderer(renderer, &uniform, &output)
            .map_err(js)?;
        let texture = device.create_texture_2d(desc, None).map_err(js)?;
        let view = device.create_render_target_view(&texture).map_err(js)?;
        context.set_render_target(Some(&view)).map_err(js)?;
        context.draw(renderer, 3, 0).map_err(js)?;
        targets.push((texture, channel));
    }

    let staging = device
        .create_texture_2d(
            Texture2DDesc {
                bind: TextureBind(0),
                usage: TextureUsage::Staging(CpuAccess::Read),
                ..desc
            },
            None,
        )
        .map_err(js)?;
    for (texture, channel) in targets {
        context
            .copy_texture_2d(renderer, &staging, &texture)
            .map_err(js)?;
        let mapped = context
            .map_texture_2d(renderer, &staging, 0, 0, MapMode::Read)
            .await
            .map_err(js)?;
        let actual = mapped.bytes().unwrap();
        let expected = [channel, 0, 0, channel];
        if actual.chunks_exact(4).any(|pixel| pixel != expected) {
            return Err(js(format!(
                "GPU constant pixels {actual:?}, expected {expected:?}"
            )));
        }
        mapped.unmap().map_err(js)?;
    }
    Ok(())
}
