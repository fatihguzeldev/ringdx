use super::*;

#[test]
fn bitmap_surface_identity_survives_brush_retention_of_a_nonzero_mip() {
    use crate::direct3d11::{Texture2DDesc, TextureBind, TextureUsage};
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut h = Guest::new(width);
        let mut gpu = Backend;
        let factory = factory();
        let mut p = Process::new(factory.clone());
        let out = h.base + 64;
        let device = Device::new(factory.enum_adapter(0).unwrap(), &gpu);
        let texture = device
            .create_texture_2d(
                Texture2DDesc {
                    width: 8,
                    height: 4,
                    mip_levels: 2,
                    format: crate::graphics::PixelFormat::Abgr8888,
                    usage: TextureUsage::Default,
                    bind: TextureBind::SHADER_RESOURCE | TextureBind::RENDER_TARGET,
                },
                None,
            )
            .unwrap();
        p.output(
            &mut h,
            out,
            Object::Texture2D(texture.clone()),
            Interface::DxgiResource1,
        )
        .unwrap();
        let resource = memory::pointer(&h, out).unwrap();
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(p.invoke(&mut h, &mut gpu, $o, $s, $a))
            };
        }
        call!(resource, 12, &[1, out]).unwrap();
        let surface = memory::pointer(&h, out).unwrap();
        let create = frame(&mut h, 512, &[surface, 0, out], None);
        let result =
            ready(p.invoke_export(&mut h, &mut gpu, Export::D2D1CreateDeviceContext, create))
                .unwrap();
        assert_eq!(result.value, ReturnValue::HResult(0));
        let ctx = memory::pointer(&h, out).unwrap();
        call!(ctx, 62, &[surface, 0, out]).unwrap();
        let bitmap = memory::pointer(&h, out).unwrap();
        assert_eq!(call!(bitmap, 12, &[]), Ok(1));
        call!(bitmap, 5, &[out]).unwrap();
        assert_eq!(
            memory::read::<8>(&h, out).unwrap(),
            [4, 0, 0, 0, 2, 0, 0, 0]
        );
        let bytes = h.store(192, &[19; 32]);
        call!(bitmap, 10, &[0, bytes, 16]).unwrap();
        let image = dxgi_resource12::surface_image(&texture, 1).unwrap().0;
        assert_eq!(image.try_read(<[u8]>::to_vec).unwrap(), [19; 32]);
        call!(ctx, 7, &[bitmap, 0, 0, out]).unwrap();
        let brush = memory::pointer(&h, out).unwrap();
        assert_eq!(call!(bitmap, 2, &[]), Ok(0));
        call!(brush, 15, &[out]).unwrap();
        let bitmap = memory::pointer(&h, out).unwrap();
        call!(bitmap, 13, &[out]).unwrap();
        let result = memory::pointer(&h, out).unwrap();
        assert_eq!(
            h.interface(result).unwrap().id,
            h.interface(surface).unwrap().id
        );
    }
}

#[test]
fn d2d_overlay_and_on12_checkout_exclude_each_other_before_and_after_import() {
    use crate::{
        direct3d::d3d12::{Devices, ResourceState as State},
        direct3d11::{Texture2DDesc, TextureBind, TextureResource, TextureUsage},
        graphics::PixelFormat,
    };
    let mut gpu = Backend;
    let factory = factory();
    let native = Devices::default()
        .create(1, factory.enum_adapter(0).unwrap(), &gpu)
        .unwrap();
    let device = Device::bind_on12(&native, &gpu, &[], 0).unwrap();
    let queue = &device.direct_queues().unwrap()[0];
    for wrapped in [false, true] {
        let mut h = Guest::new(PointerWidth::Bits64);
        let mut p = Process::new(factory.clone());
        let out = h.base + 64;
        let texture = if wrapped {
            let target = native
                .create_render_target(2, 2, PixelFormat::Abgr8888, State::COMMON)
                .unwrap();
            device
                .create_wrapped_texture(
                    &target,
                    Default::default(),
                    State::RENDER_TARGET,
                    State::COMMON,
                )
                .unwrap()
        } else {
            device
                .create_texture_2d(
                    Texture2DDesc {
                        width: 2,
                        height: 2,
                        mip_levels: 1,
                        format: PixelFormat::Abgr8888,
                        usage: TextureUsage::Default,
                        bind: TextureBind::RENDER_TARGET,
                    },
                    None,
                )
                .unwrap()
        };
        p.output(
            &mut h,
            out,
            Object::Texture2D(texture.clone()),
            Interface::DxgiSurface,
        )
        .unwrap();
        let surface = memory::pointer(&h, out).unwrap();
        let create = frame(&mut h, 512, &[surface, 0, out], None);
        let result =
            ready(p.invoke_export(&mut h, &mut gpu, Export::D2D1CreateDeviceContext, create))
                .unwrap();
        assert_eq!(result.value, ReturnValue::HResult(0));
        let ctx = memory::pointer(&h, out).unwrap();
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(p.invoke(&mut h, &mut gpu, $o, $s, $a))
            };
        }
        call!(ctx, 75, &[out]).unwrap();
        let bitmap = memory::pointer(&h, out).unwrap();
        let data = h.store(192, &[12; 16]);
        let resources = [TextureResource::Texture2D(texture.clone())];
        let release = || {
            if wrapped {
                device.release_wrapped_resources(Some(&resources))
            } else {
                device.unwrap_underlying_resource(&texture, queue).map(drop)
            }
        };
        call!(ctx, 48, &[]).unwrap();
        assert_eq!(release(), Err(Error::INVALID_CALL));
        call!(ctx, 49, &[0, 0]).unwrap();
        release().unwrap();
        let wrong = crate::direct2d::Error::WRONG_STATE.into();
        assert_eq!(call!(bitmap, 10, &[0, data, 8]), Err(wrong));
        call!(ctx, 48, &[]).unwrap();
        assert_eq!(call!(ctx, 49, &[0, 0]), Err(wrong));
        if wrapped {
            device.immediate_context().flush(&mut gpu).unwrap();
            device.acquire_wrapped_resources(&resources).unwrap();
        } else {
            device.return_underlying_resource(&texture, &[]).unwrap();
        }
        call!(bitmap, 10, &[0, data, 8]).unwrap();
    }
}

#[test]
fn dxgi_image_views_share_live_producer_leases_and_reject_the_active_target() {
    use crate::direct2d as d2;
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let (mut h, mut p, mut gpu, ctx, bitmap) = drawable(width);
        let out = h.base + 64;
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(p.invoke(&mut h, &mut gpu, $o, $s, $a))
            };
        }
        call!(bitmap, 13, &[out]).unwrap();
        let surface = memory::pointer(&h, out).unwrap();
        let array = h.store(256, &surface.to_le_bytes()[..memory::pointer_bytes(&h)]);
        macro_rules! create {
            ($count:expr,$space:expr,$flags:expr) => {
                super::modern::drawing(
                    &mut h,
                    &mut p,
                    &mut gpu,
                    ctx,
                    100,
                    &[array, $count, $space, $flags, out],
                )
            };
        }
        assert_eq!(create!(0, 0, 0), Err(Error::INVALID_ARGUMENT));
        assert_eq!(create!(1, 0, 2), Err(Error::INVALID_ARGUMENT));
        assert_eq!(
            create!(1, 5, 0),
            Err(d2::Error::UNSUPPORTED_PIXEL_FORMAT.into())
        );
        create!(1, 0, 1).unwrap();
        let image = memory::pointer(&h, out).unwrap();
        assert_eq!(
            h.interface(image).unwrap().interface(),
            Interface::D2dImageSource
        );
        call!(surface, 2, &[]).unwrap();
        call!(image, 4, &[]).unwrap();
        call!(image, 5, &[out]).unwrap();
        assert_eq!(memory::read::<4>(&h, out).unwrap(), [0; 4]);
        call!(ctx, 74, &[bitmap]).unwrap();
        call!(ctx, 48, &[]).unwrap();
        call!(ctx, 83, &[image, 0, 0, 0, 0]).unwrap();
        assert_eq!(
            call!(ctx, 49, &[0, 0]),
            Err(d2::Error::BITMAP_BOUND_AS_TARGET.into())
        );
        let props = h.store(
            288,
            [87u32, 1, 0, 0, 1, 0, 0, 0]
                .map(u32::to_le_bytes)
                .as_flattened(),
        );
        call!(ctx, 57, &[8 | 8u64 << 32, 0, 0, props, out]).unwrap();
        let target = memory::pointer(&h, out).unwrap();
        call!(ctx, 74, &[target]).unwrap();
        let Object::Canvas(value) = p.object(h.interface(bitmap).unwrap()).unwrap() else {
            panic!()
        };
        let super::super::super::canvas::Canvas::Bitmap {
            bitmap: original, ..
        } = value.as_ref()
        else {
            panic!()
        };
        let retained = original.clone();
        let pixels = [25u8; 16 * 12 * 4];
        retained
            .copy_from_memory([0, 0, 16, 12], &pixels, 64)
            .unwrap();
        call!(ctx, 48, &[]).unwrap();
        call!(ctx, 83, &[image, 0, 0, 0, 0]).unwrap();
        call!(image, 2, &[]).unwrap();
        assert_eq!(
            retained.copy_from_memory([0, 0, 16, 12], &pixels, 64),
            Err(d2::Error::WRONG_STATE)
        );
        call!(ctx, 49, &[0, 0]).unwrap();
        retained
            .copy_from_memory([0, 0, 16, 12], &pixels, 64)
            .unwrap();
        assert_eq!(gpu.0[0].bounds, [0., 0., 8., 8.]);
    }
}
