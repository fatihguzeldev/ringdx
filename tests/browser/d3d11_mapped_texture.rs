#[wasm_bindgen]
impl Probe {
    pub async fn verify_d3d11_mapped_texture(&mut self) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                abi::{ContextMethod, Export, Interface, Process, ReturnValue},
                creation::{DRIVER_HARDWARE, SDK_VERSION},
            },
            dxgi::{AdapterDesc, Factory},
            graphics::PointerWidth,
        };

        let renderer = &mut self.renderer;
        let factory = Factory::new(vec![AdapterDesc::new(309)]).map_err(js)?;
        for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
            let mut host = FeatureLevelGuest {
                width,
                memory: [0; 2048],
                interfaces: Vec::new(),
                window: None,
            };
            let mut process = Process::new(factory.clone());
            host.words(8, &[0xb100]);
            let frame =
                host.export_frame(&[0, DRIVER_HARDWARE, 0, 0, 8, 1, SDK_VERSION, 24, 40, 48]);
            let created = process
                .invoke_export(&mut host, renderer, Export::D3D11CreateDevice, frame)
                .await
                .map_err(js)?;
            if created.value != ReturnValue::HResult(0) {
                return Err(js(format!(
                    "Creating the 11.3 mapped texture fixture: {created:?}"
                )));
            }
            let base = host.pointer(24).map_err(js)?;
            macro_rules! call {
                ($object:expr, $slot:expr, $args:expr) => {
                    process
                        .invoke(&mut host, renderer, $object, $slot, $args)
                        .await
                        .map_err(js)?
                };
            }
            host.memory[256..272].copy_from_slice(&Interface::Device3.iid());
            call!(base, 0, &[256, 64]);
            let device = host.pointer(64).map_err(js)?;
            call!(device, 61, &[80]);
            let context = host.pointer(80).map_err(js)?;
            let descriptor = [4, 2, 1, 1, 28, 1, 0, 0, 0x20, 0x30000, 0, 0];
            host.words(288, &descriptor);
            call!(device, 54, &[288, 0, 96]);
            let texture = host.pointer(96).map_err(js)?;
            call!(device, 59, &[texture, 0, 112]);
            let view = host.pointer(112).map_err(js)?;
            host.words(352, &[0, 0, 1f32.to_bits(), 1f32.to_bits()]);
            call!(
                context,
                ContextMethod::ClearRenderTargetView as u32,
                &[view, 352]
            );
            call!(context, ContextMethod::Map as u32, &[texture, 0, 3, 0, 0]);
            call!(device, 64, &[400, 20, 0, texture, 0, 0]);
            if host.memory[400..416] != [0, 0, 255, 255].repeat(4)
                || host.memory[420..436] != [0, 0, 255, 255].repeat(4)
            {
                return Err(js(
                    "ReadFromSubresource did not observe the queued GPU clear",
                ));
            }
            host.words(368, &[1, 0, 0, 2, 2, 1]);
            host.memory[448..460]
                .copy_from_slice(&[255, 0, 0, 255, 19, 19, 19, 19, 0, 255, 0, 255]);
            call!(device, 63, &[texture, 0, 368, 448, 8, 0]);
            call!(context, ContextMethod::Unmap as u32, &[texture, 0]);

            host.words(288, &[4, 2, 1, 1, 28, 1, 0, 3, 0, 0x20000, 0, 0]);
            call!(device, 54, &[288, 0, 128]);
            let staging = host.pointer(128).map_err(js)?;
            call!(
                context,
                ContextMethod::CopyResource as u32,
                &[staging, texture]
            );
            call!(context, ContextMethod::Map as u32, &[staging, 0, 1, 0, 512]);
            let bytes = host.pointer(512).map_err(js)? as usize;
            let pitch_offset = 512 + host.pointer_bytes();
            let pitch = u32::from_le_bytes(
                host.memory[pitch_offset..pitch_offset + 4]
                    .try_into()
                    .unwrap(),
            ) as usize;
            let blue = [0, 0, 255, 255];
            for (row, replacement) in [[255, 0, 0, 255], [0, 255, 0, 255]].into_iter().enumerate() {
                let addr = bytes + row * pitch;
                let expected = [blue, replacement, blue, blue].concat();
                if host.memory[addr..addr + 16] != expected {
                    return Err(js(format!(
                        "WriteToSubresource {width:?} row {row}: {:?}",
                        &host.memory[addr..addr + 16]
                    )));
                }
            }
            call!(context, ContextMethod::Unmap as u32, &[staging, 0]);
            process.retire(&mut host);
        }
        Ok(())
    }
}
