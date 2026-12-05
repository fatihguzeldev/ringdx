#[wasm_bindgen]
impl Probe {
    pub fn tiled_resources_tier(&self) -> u32 {
        ringdx::graphics::Renderer::tiled_resources_tier(&self.renderer)
    }

    pub async fn verify_d3d11_tiled_guest(&mut self) -> Result<(), JsValue> {
        use ringdx::{
            direct3d11::{
                abi::{DeviceMethod, Export, Interface, Process, ReturnValue},
                creation::{DRIVER_HARDWARE, SDK_VERSION},
                queries::{
                    FEATURE_D3D11_OPTIONS1, FEATURE_D3D11_OPTIONS2, FEATURE_FORMAT_SUPPORT2,
                },
            },
            dxgi::{AdapterDesc, Factory},
            graphics::PointerWidth,
        };
        let renderer = &mut self.renderer;
        let factory = Factory::new(vec![AdapterDesc::new(313)]).map_err(js)?;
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
                    "Creating the tiled 11.3 guest device: {created:?}"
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
            let check = DeviceMethod::CheckFeatureSupport as u32;
            call!(base, check, &[u64::from(FEATURE_D3D11_OPTIONS1), 256, 16]);
            call!(base, check, &[u64::from(FEATURE_D3D11_OPTIONS2), 272, 32]);
            if &host.memory[256..264] != bytemuck::bytes_of(&[3u32, 1])
                || host.memory[288..292] != 3u32.to_le_bytes()
            {
                return Err(js(format!(
                    "Guest reported inconsistent tiled tiers: {:?}",
                    &host.memory[256..304]
                )));
            }
            host.words(320, &[28, 0]);
            call!(base, check, &[u64::from(FEATURE_FORMAT_SUPPORT2), 320, 8]);
            let format_support = u32::from_le_bytes(host.memory[324..328].try_into().unwrap());
            if format_support & 0x200 == 0 {
                return Err(js("Guest RGBA8 format is missing tiled support"));
            }
            host.words(320, &[103, 0]);
            call!(base, check, &[u64::from(FEATURE_FORMAT_SUPPORT2), 320, 8]);
            let format_support = u32::from_le_bytes(host.memory[324..328].try_into().unwrap());
            if format_support & 0x200 != 0 {
                return Err(js("Guest NV12 format published tiled support"));
            }
            host.memory[336..352].copy_from_slice(&Interface::Device3.iid());
            call!(base, 0, &[336, 64]);
            let device = host.pointer(64).map_err(js)?;
            call!(device, 53, &[28, 4, 1, 368]);
            call!(device, 53, &[28, 8, 1, 372]);
            if &host.memory[368..376] != bytemuck::bytes_of(&[1u32, 0]) {
                return Err(js(
                    "Guest tiled quality level query did not distinguish 4x and 8x",
                ));
            }

            host.words(400, &[64, 32, 32, 1, 41, 0, 8, 0, 0x40000, 0]);
            call!(device, 55, &[400, 0, 96]);
            let volume = host.pointer(96).map_err(js)?;
            host.words(452, &[1]);
            call!(device, 52, &[volume, 456, 464, 480, 452, 0, 496]);
            if host.memory[456..460] != 4u32.to_le_bytes()
                || &host.memory[480..492] != bytemuck::bytes_of(&[32u32, 32, 16])
                || &host.memory[496..504] != bytemuck::bytes_of(&[2u32, 0x0002_0001])
            {
                return Err(js(format!(
                    "Guest volume tiling layout differs for {width:?}"
                )));
            }
            process.retire(&mut host);
        }
        Ok(())
    }

    pub async fn verify_d3d11_mapped_texture(&mut self) -> Result<(), JsValue> {
        self.verify_d3d11_mapped_texture_at_level(0xb100).await
    }

    pub async fn verify_d3d11_mapped_texture_at_level(
        &mut self,
        level: u32,
    ) -> Result<(), JsValue> {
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
            host.words(8, &[level]);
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
