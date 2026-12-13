#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PixelExchange {
    Wave,
    Branch,
    Loop,
    Wide,
    Quad,
    Mixed,
    Coverage,
}

async fn verify_pixel_exchange(
    renderer: &mut Renderer,
    device: &d3d12::Device,
    exchange: PixelExchange,
) -> Result<(), JsValue> {
    let shader: &[u8] = match exchange {
        PixelExchange::Wide => include_bytes!("../support/dxil/wave64.ps.dxil"),
        PixelExchange::Loop => include_bytes!("../support/dxil/wave_loop.ps.dxil"),
        PixelExchange::Branch => include_bytes!("../support/dxil/wave_branch.ps.dxil"),
        PixelExchange::Wave => include_bytes!("../support/dxil/wave.ps.dxil"),
        PixelExchange::Quad => include_bytes!("../support/dxil/quad.ps.dxil"),
        PixelExchange::Mixed => include_bytes!("../support/dxil/quad_wave.ps.dxil"),
        PixelExchange::Coverage => include_bytes!("../support/dxil/wave_coverage.ps.dxil"),
    };
    use ringdx::graphics::{
        PixelFormat,
        modern::{VertexAttribute, VertexFormat},
        programmable::Assembly,
    };
    let pipeline = device.create_graphics_pipeline(
        &modern_shader_bytes::position_only_vertex_shader(),
        shader,
        Assembly::Triangles,
        &[VertexAttribute {
            location: 0,
            offset: 0,
            format: VertexFormat::Float4,
        }],
    );
    if exchange != PixelExchange::Quad
        && !ringdx::graphics::Renderer::supports_software_pixel_waves(renderer)
        && (exchange == PixelExchange::Coverage || !device.supports_pixel_waves())
    {
        return match pipeline {
            Err(d3d12::Error::UNSUPPORTED) => Ok(()),
            _ => Err(js("D3D12 pixel wave capability mismatch")),
        };
    }
    let pipeline = pipeline.map_err(stage("pixel exchange pipeline"))?;
    let before = renderer.statistics().readbacks;
    // The partial tile at the edge must count only participating fragments.
    let target = device
        .create_render_target(13, 7, PixelFormat::Abgr8888, S::COMMON)
        .map_err(js)?;
    let vertices = device
        .create_buffer(HeapType::Upload, 48, S::GENERIC_READ)
        .map_err(js)?;
    vertices
        .write(
            0,
            bytemuck::cast_slice(&[[-1f32, 1., 0., 1.], [3., 1., 0., 1.], [-1., -3., 0., 1.]]),
        )
        .map_err(js)?;
    let allocator = device
        .create_command_allocator(QueueType::Direct)
        .map_err(js)?;
    let mut list = device.create_command_list(0, &allocator).map_err(js)?;
    list.transition_texture(&target, S::COMMON, S::RENDER_TARGET, Transition::Full);
    list.clear_render_target(&target, [0.; 4]);
    list.set_render_target(&target);
    list.set_vertex_buffer(&vertices, 0, 16);
    list.set_graphics_pipeline(&pipeline);
    list.draw_instanced(0..3, 0..1);
    list.transition_texture(&target, S::RENDER_TARGET, S::COPY_SOURCE, Transition::Full);
    list.close().map_err(js)?;
    let queue = device
        .create_command_queue(QueueType::Direct, 0, 0)
        .map_err(js)?;
    queue.execute_command_lists(&[&list]).map_err(js)?;
    device.submit(renderer).map_err(stage("pixel exchange"))?;
    let pixels = target.read_pixels(renderer).await.map_err(js)?;
    if pixels.len() != 13 * 7 * 4 || renderer.statistics().readbacks != before + 1 {
        return Err(js("D3D12 pixel exchange readback mismatch"));
    }
    for (i, pixel) in pixels.chunks_exact(4).enumerate() {
        let (x, y) = (i % 13, i / 13);
        let lane = (x & 1) + 2 * (y & 1);
        let expected = if exchange == PixelExchange::Coverage && lane == 0 && x < 12 && y < 6 {
            [0; 4]
        } else if !matches!(exchange, PixelExchange::Quad | PixelExchange::Mixed) {
            [255; 4]
        } else {
            // Quad reads include helper lanes beyond the odd target edges.
            [lane ^ 1, lane ^ 2, lane ^ 3, 2].map(|n| [0, 64, 128, 191][n])
        };
        if pixel != expected {
            return Err(js(format!(
                "D3D12 {exchange:?} pixel {i} returned {pixel:?}, expected {expected:?}"
            )));
        }
    }
    Ok(())
}
