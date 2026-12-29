use super::*;

// Keep input words and ABI padding intact, including the byte-sized
// PlaneCount output and pointer-bearing Agility SDK structures.
pub(super) fn check(
    h: &mut impl Host,
    device: &api::Device,
    args: Arguments<'_>,
    sdk: u32,
) -> Result<u64> {
    let feature = args.u32(0);
    let address = args[1];
    let size = args.u32(2) as usize;
    let width = memory::pointer_bytes(h);
    let expected = match feature {
        0 => 60,
        1 | 4 | 53 | 59 | 65 => 16,
        2 => 3 * width,
        3 | 20 | 23 | 27 | 41 | 43 | 64 | 71 => 12,
        5 | 6 | 10 | 18 | 24 | 25 | 28 | 32 | 33 | 39 | 44..=46 | 49 | 68 | 70 => 8,
        7 | 12 | 19 | 22 | 36 | 40 | 47 | 50 | 52 | 54 | 56 | 57 | 60 | 63 | 67 | 73 | 79 => 4,
        8 | 37 | 42 => 24,
        16 | 21 | 30 => 20,
        48 => 40,
        51 => 32,
        55 => width + 16,
        61 => 288,
        69 => 16 + 4 * width,
        _ => return Err(Error::INVALID_ARGUMENT),
    };
    if size != expected {
        return Err(Error::INVALID_ARGUMENT);
    }
    device.check_live()?;
    memory::validate_output(h, address, size)?;
    if feature == 61 {
        // No native shader-cache ABI or adapter family. Keep the 128-WCHAR
        // name and four version fields off the common query's stack.
        return memory::bytes(h, address, &[0; 288]);
    }
    let mut bytes = [0u8; 60];
    let data = &mut bytes[..size];
    h.read(address, data)?;
    let input = memory::at_u32(data, 0);
    let write = |data: &mut [u8], index: usize, value: u32| {
        data[4 * index..4 * index + 4].copy_from_slice(&value.to_le_bytes());
    };
    match feature {
        0 => {
            data.fill(0);
            let raster = device.raster_capabilities();
            let caps = device.qualification();
            write(data, 1, caps.output_logic.into());
            write(data, 3, caps.tiled_resources_tier);
            write(data, 4, caps.resource_binding_tier);
            write(data, 14, caps.resource_heap_tier);
            write(data, 5, raster.ps_specified_stencil_ref.into());
            write(data, 6, caps.additional_typed_loads.into());
            write(data, 7, raster.rasterizer_ordered_views.into());
            write(data, 8, raster.conservative_rasterization_tier);
            write(data, 9, address_bits(device));
            write(
                data,
                13,
                raster.vp_and_rt_array_index_from_any_shader.into(),
            );
        }
        1 | 10 | 16 | 24 | 33 => {
            if input != 0 {
                return Err(Error::INVALID_ARGUMENT);
            }
            data[4..].fill(0);
        }
        2 => {
            if input == 0 {
                return Err(Error::INVALID_ARGUMENT);
            }
            let ptr = memory::at_pointer(h, data, width);
            let len = (input as usize)
                .checked_mul(4)
                .ok_or(Error::INVALID_ARGUMENT)?;
            memory::span(h, ptr, len)?;
            h.validate_read(ptr, len)?;
            let mut best = 0;
            for i in 0..input {
                let level = u32::from_le_bytes(memory::read(h, ptr + u64::from(i) * 4)?);
                if !matches!(
                    level,
                    0x9100
                        | 0x9200
                        | 0x9300
                        | 0xa000
                        | 0xa100
                        | 0xb000
                        | 0xb100
                        | 0xc000
                        | 0xc100
                        | 0xc200
                ) {
                    return Err(Error::INVALID_ARGUMENT);
                }
                if device.feature_level().is_some_and(|max| level <= max) {
                    best = best.max(level);
                }
            }
            write(data, width / 2, best);
        }
        3 => {
            let [first, second] = device.format_support(input)?;
            write(data, 1, first);
            write(data, 2, second);
        }
        4 => {
            let count = device.multisample_quality_levels(
                input,
                memory::at_u32(data, 4),
                memory::at_u32(data, 8),
            )?;
            write(data, 3, count);
        }
        5 => {
            if !api::features::valid_format(input) {
                return Err(Error::INVALID_ARGUMENT);
            }
            data[4] = match input {
                0 => 0,
                19..=22 | 44..=47 | 103..=106 | 110 | 130 => 2,
                131 | 132 => 3,
                _ => 1,
            };
        }
        6 => {
            write(data, 0, address_bits(device));
            write(data, 1, 64);
        }
        7 => {
            if !matches!(input, 0x51 | 0x60..=0x69) {
                return Err(Error::INVALID_ARGUMENT);
            }
            let model = device.shader_model();
            if model == 0 {
                return Err(Error::UNSUPPORTED);
            }
            write(data, 0, model.min(input));
        }
        8 => {
            data.fill(0);
            if let Some([min, max]) = device.qualification().wave_lanes {
                write(data, 0, 1);
                write(data, 1, min);
                write(data, 2, max);
            }
            // WebGPU supplies no physical SIMD population. Do not report
            // the per-workgroup limit as a device-wide lane count.
            write(data, 4, 1);
        }
        12 => {
            if !(1..=3).contains(&input) {
                return Err(Error::INVALID_ARGUMENT);
            }
            write(data, 0, input.min(2));
        }
        20 => {
            let priority = memory::at_u32(data, 4);
            let ok = matches!(input, 0 | 2 | 3) && matches!(priority, 0 | 100);
            write(data, 2, ok.into());
        }
        37 => {
            data.fill(0);
            write(data, 0, device.supports_mesh_statistics().into());
        }
        // OPTIONS18 validates the runtime API. OPTIONS5 stays at Tier 0
        // because the command list emulates the pass on ordinary GPU work.
        47 => write(data, 0, device.qualification().render_passes.into()),
        50 => write(data, 0, device.qualification().predication.into()),
        51 => {
            let dimension = memory::at_u32(data, 4);
            if !(1..=4).contains(&dimension) || !api::features::valid_format(input) {
                return Err(Error::INVALID_ARGUMENT);
            }
            let supported = match heap::properties(&data[8..28]) {
                Ok(_) if dimension == 1 => input == 0 && device.buffer_limit() >= 65536,
                Ok(api::HeapType::Default) => {
                    // The aspect-only depth/stencil formats can describe views,
                    // but cannot themselves be placed as resources.
                    let [roles, _] = device.format_support(input)?;
                    !matches!(input, 21 | 22 | 46 | 47) && roles & (0x10 << (dimension - 2)) != 0
                }
                Ok(_) | Err(Error::UNSUPPORTED) => false,
                Err(e) => return Err(e),
            };
            write(data, 7, supported.into());
        }
        53 => {
            data.fill(0);
            // A public device must implement at least ExecuteIndirect Tier 1.0.
            // The host-only subset cannot advertise that tier.
            if device.feature_level().is_some() {
                write(data, 1, 10);
            }
        }
        55 => {
            let desc = memory::at_pointer(h, data, 0);
            if desc != 0 {
                let raw = memory::read::<80>(h, desc)?;
                if !matches!(memory::at_u32(&raw, 0), 2..=4)
                    || !api::features::valid_format(memory::at_u32(&raw, 32))
                    || memory::at_u32(&raw, 44) != 4
                {
                    return Err(Error::INVALID_ARGUMENT);
                }
                data[width..width + 8].fill(0);
            }
            // A tier-only probe leaves Support1 and Support2 untouched.
            data[width + 8..].fill(0);
        }
        59 => {
            if input != 0 || memory::at_u32(data, 4) > 6 {
                return Err(Error::INVALID_ARGUMENT);
            }
            data[8..].fill(0);
        }
        64 => {
            if input > 6 || !matches!(memory::at_u32(data, 4), 0..=29 | 31 | u32::MAX) {
                return Err(Error::INVALID_ARGUMENT);
            }
            write(data, 2, 0);
        }
        65 => {
            // OPTIONS22 defaults to the ordinary per-dimension limits.
            data[..8].fill(0);
            write(data, 2, 65535);
            write(data, 3, 65535);
        }
        69 => {
            // Exchange requires driver-owned MLIR data. No nested buffers
            // may be read or published when the IR version is unavailable.
            return Err(if input <= 2 {
                Error::UNSUPPORTED
            } else {
                Error::INVALID_ARGUMENT
            });
        }
        // Fully output-only option structs. Zero is the documented absence
        // value for DXR, VRS, mesh shaders, sampler feedback and work graphs.
        _ => data.fill(0),
    }
    // Only tiered capabilities introduced with the 620 query are clamped.
    // Input-keyed format queries and earlier tiers are never rewritten.
    if sdk < 620 {
        match feature {
            59 => data[8..].fill(0),
            63 | 67 => data.fill(0),
            _ => {}
        }
    }
    memory::bytes(h, address, data)
}

fn address_bits(device: &api::Device) -> u32 {
    u64::BITS - device.buffer_limit().saturating_sub(1).leading_zeros()
}
