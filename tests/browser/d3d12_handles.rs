// Dynamic DXIL handles use native registers b21, t17 and u13. The tables
// exposed by the typed API use the compact slots allocated during linkage.
async fn verify_dxil_handles(
    renderer: &mut Renderer,
    device: &d3d12::Device,
) -> Result<(), JsValue> {
    let before = renderer.statistics().readbacks;
    let result = dispatch_dxil_handles(renderer, device).await.map_err(js)?;
    let expected = [43u32, 96, 0, 1f32.to_bits()];
    if &*result != bytemuck::cast_slice::<u32, u8>(&expected)
        || renderer.statistics().readbacks != before + 1
    {
        return Err(js(format!("DXIL indexed resources returned {result:?}")));
    }
    Ok(())
}

async fn dispatch_dxil_handles(
    renderer: &mut Renderer,
    device: &d3d12::Device,
) -> d3d12::Result<std::rc::Rc<[u8]>> {
    use ringdx::graphics::{
        AddressMode, BufferImageCopy, PixelFormat, Rect,
        modern::{Filter, SamplerDesc},
    };
    let buffers = device
        .create_compute_pipeline(include_bytes!("../support/dxil/indexed_buffers.cs.dxil"))?
        .create_table()?;
    let textures = device
        .create_compute_pipeline(include_bytes!("../support/dxil/indexed_textures.cs.dxil"))?
        .create_table()?;
    let constants = device.create_buffer(HeapType::Upload, 768, S::GENERIC_READ)?;
    let pixels = device.create_buffer(HeapType::Upload, 1024, S::GENERIC_READ)?;
    let result = device.create_buffer(HeapType::Readback, 16, S::COPY_DEST)?;
    let allocator = device.create_command_allocator(QueueType::Direct)?;
    let mut list = device.create_command_list(0, &allocator)?;
    for slot in 0..2u32 {
        let start = slot * 256;
        constants.write(start, &(40 + slot * 40).to_le_bytes())?;
        buffers.write_cbv(slot, Some((&constants, start..start + 256)))?;
        let input = device.create_buffer(HeapType::Upload, 4, S::GENERIC_READ)?;
        input.write(0, &(3 + slot * 13).to_le_bytes())?;
        buffers.write_srv(slot, Some((&input, 0..4)))?;

        let offset = slot * 512;
        let red = if slot == 0 { 255 } else { 0 };
        pixels.write(offset, &[red, 0, 0, 255, 255 - red, 0, 0, 255])?;
        let image = device.create_texture_2d([2, 1], PixelFormat::Abgr8888, 1, 0, S::COPY_DEST)?;
        list.copy_buffer_texture(
            &pixels,
            &image,
            BufferImageCopy {
                offset,
                pitch: 256,
                region: Rect {
                    left: 0,
                    top: 0,
                    right: 2,
                    bottom: 1,
                },
                to_image: true,
            },
        );
        list.transition_texture(
            &image,
            S::COPY_DEST,
            S::NON_PIXEL_SHADER_RESOURCE,
            Transition::Full,
        );
        textures.write_texture_srv(slot, Some(&image))?;
        // The uniform texture selector picks image one. At x=1.25, wrap
        // samples the black texel and clamp samples the white texel.
        let sampler = SamplerDesc {
            min: Filter::Point,
            mag: Filter::Point,
            mip: Filter::Point,
            u: if slot == 0 {
                AddressMode::Wrap
            } else {
                AddressMode::Clamp
            },
            v: AddressMode::Clamp,
            w: AddressMode::Clamp,
            lod_min: 0.,
            lod_max: 1.,
        };
        textures.write_sampler(slot, Some(sampler.into()))?;
    }
    constants.write(512, &1u32.to_le_bytes())?;
    textures.write_cbv(0, Some((&constants, 512..768)))?;
    for (table, base) in [(buffers, 0), (textures, 8)] {
        let outputs = [
            device.create_buffer(HeapType::Default, 4, S::UNORDERED_ACCESS)?,
            device.create_buffer(HeapType::Default, 4, S::UNORDERED_ACCESS)?,
        ];
        for (slot, output) in outputs.iter().enumerate() {
            table.write_uav(slot as u32, Some((output, 0..4)))?;
        }
        list.set_compute_table(&table);
        list.dispatch([1; 3]);
        for (slot, output) in outputs.iter().enumerate() {
            list.transition_buffer(
                output,
                S::UNORDERED_ACCESS,
                S::COPY_SOURCE,
                Transition::Full,
            );
            list.copy_buffer_region(&result, base + 4 * slot as u32, output, 0, 4);
        }
    }
    list.close()?;
    device
        .create_command_queue(QueueType::Direct, 0, 0)?
        .execute_command_lists(&[&list])?;
    device.submit(renderer)?;
    result.readback(renderer, 0, 16).await
}
