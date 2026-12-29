// VS+GS and VS+HS+DS share u1 across two targetless draws. Keep each pair
// resident and observe both the counter word and typed texture in one read.
async fn verify_preraster(renderer: &mut Renderer, device: &d3d12::Device) -> Result<(), JsValue> {
    let before = renderer.statistics().readbacks;
    let (words, wide, aliased) = preraster_words(renderer, device).await.map_err(js)?;
    // 3 vertex + 1 geometry + 3 vertex + 1 hull + 7 domain invocations.
    // Domain writes the second texel. All four stages share one counter.
    if words != [15, 8, 7] || renderer.statistics().readbacks != before + 1 {
        return Err(js(format!(
            "D3D12 graphics stage UAV counts {words:?}, readbacks {}",
            renderer.statistics().readbacks - before
        )));
    }
    if aliased != 3 * (1..=64).sum::<u32>() {
        return Err(js(format!("Shared D3D12 vertex UAV word had {aliased}")));
    }
    for (index, value) in wide.into_iter().enumerate() {
        if value != 3 * (index as u32 + 1) {
            return Err(js(format!("D3D12 vertex UAV {index} had {value}")));
        }
    }
    if device.supports_pixel_waves() {
        let before = renderer.statistics().readbacks;
        let words = expanded_wave_counters(renderer, device).await.map_err(js)?;
        // Two primitive invocations claim tickets 0 and 1. The wave reduces
        // ticket + 1 and adds that sum into each primitive's own texel.
        if words != [2, 3, 3] || renderer.statistics().readbacks != before + 1 {
            return Err(js(format!(
                "D3D12 wave counter and typed UAV words {words:?}"
            )));
        }
    }
    Ok(())
}

async fn expanded_wave_counters(
    renderer: &mut Renderer,
    device: &d3d12::Device,
) -> d3d12::Result<[u32; 3]> {
    use ringdx::graphics::{
        BufferImageCopy, PixelFormat, Rect, TypedFormat,
        modern::{InputTopology, VertexAttribute, VertexFormat},
        programmable::Assembly,
    };
    let vertices = device.create_buffer(HeapType::Upload, 192, S::GENERIC_READ)?;
    vertices.write(0, bytemuck::cast_slice(&[[1.0f32; 8]; 6]))?;
    let storage = device.create_buffer(HeapType::Default, 4100, S::UNORDERED_ACCESS)?;
    let texture = device.create_texture_2d(
        [2, 1],
        PixelFormat::Typed(TypedFormat::R32Uint),
        1,
        4,
        S::UNORDERED_ACCESS,
    )?;
    let result = device.create_buffer(HeapType::Readback, 520, S::COPY_DEST)?;
    let table = device
        .create_graphics_pipeline_stages(
            d3d12::ShaderSet {
                vertex: include_bytes!("../support/dxil/passthrough.vs.dxil"),
                geometry: include_bytes!("../support/dxil/wave_counter.gs.dxil"),
                ..Default::default()
            },
            InputTopology::Regular(Assembly::Triangles),
            &[0, 1].map(|location| VertexAttribute {
                location,
                offset: location * 16,
                format: VertexFormat::Float4,
            }),
        )?
        .create_table()?;
    // The typed helper takes linked slots. DXC reads the counter first,
    // so u1 occupies physical slot 0 and u0 occupies physical slot 1.
    table.geometry()?.write_texture_uav(1, Some(&texture))?;
    table
        .geometry()?
        .write_uav_with_counter(0, (&storage, 0..16), (&storage, 4096))?;
    let allocator = device.create_command_allocator(QueueType::Direct)?;
    let mut list = device.create_command_list(0, &allocator)?;
    list.set_vertex_buffer(&vertices, 0, 32);
    list.set_graphics_table(&table);
    // Clipping every fragment cannot suppress geometry side effects.
    list.set_scissor_rects(&[ringdx::graphics::SignedRect::new(0, 0, 0, 0)]);
    list.draw_instanced(0..6, 0..1);
    list.transition_buffer(
        &storage,
        S::UNORDERED_ACCESS,
        S::COPY_SOURCE,
        Transition::Full,
    );
    list.copy_buffer_region(&result, 0, &storage, 4096, 4);
    list.transition_texture(
        &texture,
        S::UNORDERED_ACCESS,
        S::COPY_SOURCE,
        Transition::Full,
    );
    list.copy_buffer_texture(
        &result,
        &texture,
        BufferImageCopy {
            offset: 512,
            pitch: 256,
            region: Rect {
                left: 0,
                top: 0,
                right: 2,
                bottom: 1,
            },
            to_image: false,
        },
    );
    list.close()?;
    let queue = device.create_command_queue(QueueType::Direct, 0, 0)?;
    queue.execute_command_lists(&[&list])?;
    device.submit(renderer)?;
    let data = result.readback(renderer, 0, 520).await?;
    Ok([0, 512, 516].map(|at| u32::from_le_bytes(data[at..at + 4].try_into().unwrap())))
}

async fn preraster_words(
    renderer: &mut Renderer,
    device: &d3d12::Device,
) -> d3d12::Result<([u32; 3], [u32; 64], u32)> {
    use ringdx::graphics::{
        BufferImageCopy, PixelFormat, Rect, TypedFormat,
        modern::{InputTopology, VertexAttribute, VertexFormat},
        programmable::Assembly,
    };
    let vertices = device.create_buffer(HeapType::Upload, 48, S::GENERIC_READ)?;
    vertices.write(
        0,
        bytemuck::cast_slice(&[[-1f32, 1., 0.5, 1.], [3., 1., 0.5, 1.], [-1., -3., 0.5, 1.]]),
    )?;
    let storage = device.create_buffer(HeapType::Default, 4100, S::UNORDERED_ACCESS)?;
    let texture = device.create_texture_2d(
        [2, 1],
        PixelFormat::Typed(TypedFormat::R32Uint),
        1,
        4,
        S::UNORDERED_ACCESS,
    )?;
    let result = device.create_buffer(HeapType::Readback, 520, S::COPY_DEST)?;
    let allocator = device.create_command_allocator(QueueType::Direct)?;
    let mut list = device.create_command_list(0, &allocator)?;
    list.set_vertex_buffer(&vertices, 0, 16);
    for typed in [false, true] {
        let (vs, gs, (hs, ds)) = if typed {
            (
                modern_shader_bytes::typed_uav_vertex_shader(),
                modern_shader_bytes::typed_uav_geometry_shader(),
                modern_shader_bytes::typed_uav_tessellation_shaders(),
            )
        } else {
            (
                modern_shader_bytes::counted_vertex_shader(),
                modern_shader_bytes::counted_geometry_shader(),
                modern_shader_bytes::counted_tessellation_shaders(),
            )
        };
        for (shaders, topology) in [
            (
                d3d12::ShaderSet {
                    vertex: &vs,
                    geometry: &gs,
                    ..Default::default()
                },
                InputTopology::Regular(Assembly::Triangles),
            ),
            (
                d3d12::ShaderSet {
                    vertex: &vs,
                    hull: &hs,
                    domain: &ds,
                    ..Default::default()
                },
                InputTopology::Patch(3),
            ),
        ] {
            let table = device
                .create_graphics_pipeline_stages(
                    shaders,
                    topology,
                    &[VertexAttribute {
                        location: 0,
                        offset: 0,
                        format: VertexFormat::Float4,
                    }],
                )?
                .create_table()?;
            if typed {
                table.vertex().write_texture_uav(1, Some(&texture))?;
            } else {
                table
                    .vertex()
                    .write_uav_with_counter(1, (&storage, 0..16), (&storage, 4096))?;
            }
            list.set_graphics_table(&table);
            list.draw_instanced(0..3, 0..1);
            list.uav_barrier(None);
        }
    }
    list.transition_buffer(
        &storage,
        S::UNORDERED_ACCESS,
        S::COPY_SOURCE,
        Transition::Full,
    );
    list.copy_buffer_region(&result, 0, &storage, 4096, 4);
    list.transition_texture(
        &texture,
        S::UNORDERED_ACCESS,
        S::COPY_SOURCE,
        Transition::Full,
    );
    list.copy_buffer_texture(
        &result,
        &texture,
        BufferImageCopy {
            offset: 512,
            pitch: 256,
            region: Rect {
                left: 0,
                top: 0,
                right: 2,
                bottom: 1,
            },
            to_image: false,
        },
    );
    // Keep all 64 distinct UAVs live across a single draw, then copy the
    // results to the unused gap before the typed texture's 512-byte offset.
    let pipeline = device.create_graphics_pipeline(
        &modern_shader_bytes::wide_atomic_vertex_shader(),
        &[],
        Assembly::Triangles,
        &[VertexAttribute {
            location: 0,
            offset: 0,
            format: VertexFormat::Float4,
        }],
    )?;
    let wide = pipeline.create_table()?;
    let mut outputs = Vec::new();
    for slot in 0..64 {
        let output = device.create_buffer(HeapType::Default, 4, S::UNORDERED_ACCESS)?;
        wide.vertex().write_uav(slot, Some((&output, 0..4)))?;
        outputs.push(output);
    }
    list.set_graphics_table(&wide);
    list.draw_instanced(0..3, 0..1);
    for (slot, output) in outputs.iter().enumerate() {
        list.transition_buffer(
            output,
            S::UNORDERED_ACCESS,
            S::COPY_SOURCE,
            Transition::Full,
        );
        list.copy_buffer_region(&result, 4 + 4 * slot as u32, output, 0, 4);
    }
    // The same slots now alias one word. Atomics from all invocations
    // must accumulate on that word before it is copied back once.
    let shared = device.create_buffer(HeapType::Default, 4, S::UNORDERED_ACCESS)?;
    let aliases = pipeline.create_table()?;
    for slot in 0..64 {
        aliases.vertex().write_uav(slot, Some((&shared, 0..4)))?;
    }
    list.set_graphics_table(&aliases);
    list.draw_instanced(0..3, 0..1);
    list.transition_buffer(
        &shared,
        S::UNORDERED_ACCESS,
        S::COPY_SOURCE,
        Transition::Full,
    );
    list.copy_buffer_region(&result, 260, &shared, 0, 4);
    list.close()?;
    let queue = device.create_command_queue(QueueType::Direct, 0, 0)?;
    queue.execute_command_lists(&[&list])?;
    device.submit(renderer)?;
    let data = result.readback(renderer, 0, 520).await?;
    let read = |at: usize| u32::from_le_bytes(data[at..at + 4].try_into().unwrap());
    Ok((
        [0, 512, 516].map(read),
        std::array::from_fn(|i| read(4 + 4 * i)),
        read(260),
    ))
}
