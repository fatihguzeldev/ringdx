use super::{
    DeviceMethod, Error, Host, Interface, Object, Process, Result,
    invoke::{decode_cpu_access, decode_usage, encode_cpu_access, encode_usage},
    memory::{self, Arguments},
    revision2_tiles::TILED,
};
use crate::{
    direct3d11::{
        AttachmentState, BufferUsage, CpuAccess, DepthTextureFormat, Device, Texture1DDesc,
        Texture2D, Texture2DDesc, Texture3DDesc, TextureBind, TextureData, TextureResource,
        TextureStorage, TextureUsage, VolumeData, queries,
        sharing::{RESTRICTED_CONTENT, SHARED_RESOURCE_RESTRICTIONS, ShareKind, ShareRestrictions},
        texture::{ColorFamily, TextureLayout},
    },
    graphics::{
        PixelFormat, VideoView,
        modern::{DepthReadOnly, SamplePattern, TextureAspect, TextureDimension},
    },
};
use std::{ops::Range, rc::Rc};

const GENERATE_MIPS: u32 = 1;
const SHARED: u32 = 2;
const RESOURCE_CLAMP: u32 = 0x80;
const SHARED_KEYED_MUTEX: u32 = 0x100;
const GDI_COMPATIBLE: u32 = 0x200;
const SHARED_NTHANDLE: u32 = 0x800;
const NT_KEYED: u32 = SHARED_NTHANDLE | SHARED_KEYED_MUTEX;
const HW_PROTECTED: u32 = 0x80000;
const D3D10_KEYED_MUTEX: u32 = 0x10;
const D3D10_GDI_COMPATIBLE: u32 = 0x20;

impl Process {
    pub(super) fn create_texture(
        &mut self,
        host: &mut impl Host,
        device: &Device,
        method: DeviceMethod,
        args: Arguments<'_>,
    ) -> Result<u64> {
        self.create_versioned_texture(host, device, method, None, args)
    }

    pub(super) fn create_versioned_texture(
        &mut self,
        host: &mut impl Host,
        device: &Device,
        method: DeviceMethod,
        interface: Option<Interface>,
        args: Arguments<'_>,
    ) -> Result<u64> {
        args.count(3)?;
        let (layout, access) = versioned_texture_fields(host, device, interface, args[0])?;
        let legacy = device.2.d3d10.is_some();
        let descriptor = match method {
            DeviceMethod::CreateTexture1D => read_1d(host, args[0], legacy)?,
            DeviceMethod::CreateTexture2D => {
                Descriptor::Two(read_2d(host, args[0], legacy, access.is_some())?)
            }
            DeviceMethod::CreateTexture3D => read_3d(host, args[0], legacy, access.is_some())?,
            _ => unreachable!(),
        };
        let tiled = descriptor.options().0 & TILED != 0;
        if tiled
            && (args[1] != 0
                || descriptor.options().0 & !(TILED | 4 | GENERATE_MIPS) != 0
                || layout != TextureLayout::Undefined
                || access.is_some())
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        if layout == TextureLayout::RowMajor {
            let (misc, bind, usage, samples) = descriptor.options();
            let one_subresource = match &descriptor {
                Descriptor::Two(two) => two.desc.mip_levels == 1 && two.layers == 1,
                Descriptor::Three(desc, ..) => desc.mip_levels == 1,
                Descriptor::One(..) => false,
            };
            if !one_subresource
                || usage != TextureUsage::Default
                || bind.0 != 0
                || samples != 1
                || misc & 4 != 0
            {
                return Err(Error::INVALID_ARGUMENT);
            }
        }
        let depth_family = descriptor.depth_family();
        let staging_depth = depth_family.is_some() && descriptor.is_staging();
        if args[1] != 0 && depth_family.is_some() && !staging_depth {
            return Err(Error::UNSUPPORTED);
        }
        let generate_mips = descriptor.generate_mips()?;
        let resource_clamp = descriptor.resource_clamp()?;
        let sharing = descriptor.options().0 & (SHARED | NT_KEYED | SHARED_RESOURCE_RESTRICTIONS);
        let gdi_compatible = descriptor.options().0 & GDI_COMPATIBLE != 0;
        if gdi_compatible && !host.dxgi_gdi_available() {
            return Err(crate::dxgi::Error::UNSUPPORTED.into());
        }
        if (gdi_compatible || sharing != 0) && args[2] != 0 {
            memory::validate_output(host, args[2], memory::pointer_bytes(host))?;
        }
        let family = descriptor.color_family();
        let initial = descriptor.initial_data(host, args[1])?;
        let mut texture = match descriptor {
            Descriptor::One(desc, Some(_), _, _) if !staging_depth => {
                Object::Texture2D(device.create_typeless_depth_texture_1d(desc)?)
            }
            Descriptor::One(desc, _, _, _) => Object::Texture2D(
                device.create_texture_1d(desc, initial.as_ref().map(rows).as_deref())?,
            ),
            Descriptor::Two(Two {
                desc,
                layers,
                samples,
                pattern,
                misc,
                typeless_depth,
                ..
            }) => {
                if typeless_depth.is_some() && !staging_depth {
                    if misc
                        & !(4
                            | SHARED
                            | RESOURCE_CLAMP
                            | NT_KEYED
                            | SHARED_RESOURCE_RESTRICTIONS
                            | TILED)
                        != 0
                    {
                        return Err(Error::UNSUPPORTED);
                    }
                    let mut texture = device.create_typeless_depth_texture_2d_with_pattern(
                        desc,
                        samples,
                        layers,
                        misc & 4 != 0,
                        pattern,
                    )?;
                    if let TextureStorage::Owned(allocation) = &mut texture.storage {
                        let allocation = Rc::get_mut(allocation).unwrap();
                        allocation.guest_resource_clamp = resource_clamp;
                        allocation.layout = layout;
                        allocation.default_cpu_access = access;
                    }
                    if tiled {
                        device.make_tiled_texture_2d(&mut texture)?;
                    }
                    return self.publish_created_texture(
                        host,
                        args[2],
                        Object::Texture2D(texture),
                        sharing,
                        interface,
                    );
                }
                let rows = initial.as_ref().map(rows);
                let initial = rows.as_deref();
                let texture = match (samples, layers, misc & 4 != 0) {
                    (1, layers, cube) if pattern != SamplePattern::Default => device
                        .create_single_sample_texture_2d_with_pattern(
                            desc, layers, cube, pattern, initial,
                        )?,
                    (1, 1, false) => device.create_texture_2d(desc, initial)?,
                    (1, 6, true) => device.create_texture_cube(desc, initial)?,
                    (1, layers, true) if layers.is_multiple_of(6) => {
                        device.create_cube_texture_array(desc, layers / 6, initial)?
                    }
                    (1, layers, false) => device.create_texture_2d_array(desc, layers, initial)?,
                    (samples, layers, false) if initial.is_none() => device
                        .create_multisampled_texture_2d_with_pattern(
                            desc, samples, layers, pattern,
                        )?,
                    _ => return Err(Error::UNSUPPORTED),
                };
                Object::Texture2D(texture)
            }
            Descriptor::Three(desc, _, _) => {
                let volumes = initial.as_ref().map(|data| {
                    data.iter()
                        .map(|data| VolumeData {
                            bytes: &data.bytes,
                            row_pitch: data.row_pitch,
                            slice_pitch: data.slice_pitch,
                        })
                        .collect::<Vec<_>>()
                });
                Object::Texture3D(device.create_texture_3d(desc, volumes.as_deref())?)
            }
        };
        let allocation = match &mut texture {
            Object::Texture2D(Texture2D {
                storage: TextureStorage::Owned(allocation),
                ..
            }) => allocation,
            Object::Texture3D(texture) => &mut texture.1,
            _ => unreachable!(),
        };
        let allocation = Rc::get_mut(allocation).unwrap();
        allocation.guest_generate_mips = Some(generate_mips);
        allocation.guest_resource_clamp = resource_clamp;
        allocation.layout = layout;
        allocation.default_cpu_access = access;
        allocation.gdi_compatible = gdi_compatible;
        allocation.set_color_family(family);
        allocation.typeless_depth = depth_family;
        if tiled {
            match &mut texture {
                Object::Texture2D(texture) => device.make_tiled_texture_2d(texture)?,
                Object::Texture3D(texture) => device.make_tiled_texture_3d(texture)?,
                _ => unreachable!(),
            }
        }
        self.publish_created_texture(host, args[2], texture, sharing, interface)
    }

    fn publish_created_texture(
        &mut self,
        host: &mut impl Host,
        address: u64,
        mut object: Object,
        sharing: u32,
        interface: Option<Interface>,
    ) -> Result<u64> {
        if sharing != 0 {
            let Object::Texture2D(texture) = &mut object else {
                unreachable!()
            };
            let kind = match sharing & (SHARED | NT_KEYED) {
                NT_KEYED => ShareKind::Nt,
                SHARED_KEYED_MUTEX => ShareKind::Keyed,
                _ => ShareKind::Legacy,
            };
            self.shared_textures.check_or_export(
                texture,
                kind,
                ShareRestrictions::from_misc(self.process_id, sharing),
                address != 0,
            )?;
        }
        self.publish_texture_interface(host, address, object, interface)
    }

    fn publish_texture_interface(
        &mut self,
        host: &mut impl Host,
        address: u64,
        object: Object,
        interface: Option<Interface>,
    ) -> Result<u64> {
        if address == 0 {
            return Ok(1);
        }
        let interface = interface.unwrap_or_else(|| object.primary());
        self.output(host, address, object, interface)?;
        Ok(0)
    }

    pub(super) fn create_texture_view(
        &mut self,
        host: &mut impl Host,
        device: &Device,
        method: DeviceMethod,
        args: Arguments<'_>,
        allow_cube_array: bool,
    ) -> Result<u64> {
        self.create_versioned_texture_view(host, device, method, None, args, allow_cube_array)
    }

    pub(super) fn create_versioned_texture_view(
        &mut self,
        host: &mut impl Host,
        device: &Device,
        method: DeviceMethod,
        interface: Option<Interface>,
        args: Arguments<'_>,
        allow_cube_array: bool,
    ) -> Result<u64> {
        args.count(3)?;
        let resource = self.get(host, args[0], Interface::Resource)?;
        let desc = args[1];
        if interface.is_some() && desc != 0 {
            validate_view_plane(host, desc, method, &resource)?;
        }
        let object = match (method, resource) {
            (
                DeviceMethod::CreateShaderResourceView | DeviceMethod::CreateUnorderedAccessView,
                Object::Buffer(buffer),
            ) => self.create_buffer_view(host, device, method, &buffer, desc)?,
            (DeviceMethod::CreateUnorderedAccessView, Object::Texture2D(resource)) => {
                if desc == 0 {
                    Object::TextureUav(device.create_texture_unordered_access_view(&resource, 0)?)
                } else {
                    let dimension = uav_texture_dimension(resource.dimension());
                    let (raw_format, mip, base, count) = read_uav_desc(host, desc, dimension)?;
                    let format = view_format(
                        raw_format,
                        resource.format(),
                        resource.storage.color_family(),
                    )?;
                    let end = if count == u32::MAX {
                        resource.array_size()
                    } else {
                        base.checked_add(count).ok_or(Error::INVALID_ARGUMENT)?
                    };
                    Object::TextureUav(device.create_texture_unordered_access_view_with_format(
                        &resource,
                        mip,
                        base..end,
                        Some(format),
                    )?)
                }
            }
            (DeviceMethod::CreateUnorderedAccessView, Object::Texture3D(resource)) => {
                let (mip, base, count, format) = if desc == 0 {
                    (0, 0, u32::MAX, None)
                } else {
                    let (format, mip, base, count) =
                        read_uav_desc(host, desc, TextureDimension::D3)?;
                    (
                        mip,
                        base,
                        count,
                        Some(view_format(
                            format,
                            resource.desc().format,
                            resource.1.typeless_color,
                        )?),
                    )
                };
                Object::TextureUav(device.create_volume_unordered_access_view_with_format(
                    &resource, mip, base, count, format,
                )?)
            }
            (DeviceMethod::CreateRenderTargetView, Object::Buffer(buffer)) => {
                if desc == 0 {
                    return Err(Error::INVALID_ARGUMENT);
                }
                let bytes = memory::read::<16>(host, desc)?;
                let word = |offset| memory::at_u32(&bytes, offset);
                if word(4) != 1 {
                    return Err(Error::INVALID_ARGUMENT);
                }
                let format = super::super::compute::decode_typed_buffer_format(word(0))
                    .ok_or(Error::UNSUPPORTED)?;
                let start = word(8);
                let end = start.checked_add(word(12)).ok_or(Error::INVALID_ARGUMENT)?;
                Object::RenderTarget(device.create_buffer_render_target_view(
                    &buffer,
                    format,
                    start..end,
                )?)
            }
            (DeviceMethod::CreateRenderTargetView, Object::Texture2D(resource)) => {
                let storage = resource.format();
                let requested = read_view_format(host, desc)?;
                let default = requested == 0
                    && !matches!(
                        storage,
                        PixelFormat::Typed(crate::graphics::TypedFormat::Rgb10A2XrBias)
                    )
                    && resource.storage.color_family().is_none();
                let format = if default {
                    storage
                } else {
                    view_format(requested, storage, resource.storage.color_view_family())?
                };
                let (mip, layers, dimension, _) = attachment(host, desc, &resource, false)?;
                let mut view = device
                    .create_render_target_view_dimension(&resource, mip, layers, dimension)?;
                view.reinterpret_color(format)?;
                Object::RenderTarget(view)
            }
            (DeviceMethod::CreateRenderTargetView, Object::Texture3D(resource)) => {
                let format = require_view_format(
                    host,
                    desc,
                    resource.desc().format,
                    resource.1.typeless_color,
                )?;
                let (mip, first, count) = if desc == 0 {
                    (0, 0, u32::MAX)
                } else {
                    let bytes = memory::read::<20>(host, desc)?;
                    let word = |offset| memory::at_u32(&bytes, offset);
                    if word(4) != 8 {
                        return Err(Error::INVALID_ARGUMENT);
                    }
                    (word(8), word(12), word(16))
                };
                let mut view =
                    device.create_volume_render_target_view(&resource, mip, first, count)?;
                view.reinterpret_color(format)?;
                Object::RenderTarget(view)
            }
            (DeviceMethod::CreateDepthStencilView, Object::Texture2D(resource)) => {
                let (mip, layers, dimension, read_only) = attachment(host, desc, &resource, true)?;
                Object::DepthStencil(device.create_depth_stencil_view_dimension(
                    &resource, mip, layers, read_only, dimension,
                )?)
            }
            (DeviceMethod::CreateShaderResourceView, Object::Texture2D(resource)) => {
                if desc == 0 {
                    if resource.storage.color_family().is_some() {
                        return Err(Error::INVALID_ARGUMENT);
                    }
                    Object::TextureSrv(device.create_shader_resource_view(
                        &resource,
                        0,
                        u32::MAX,
                    )?)
                } else {
                    let view = Srv::read(host, desc, allow_cube_array)?;
                    let srv = if let Some(typeless) = resource.typeless_depth_format() {
                        let aspect = [TextureAspect::Depth, TextureAspect::Stencil]
                            .into_iter()
                            .find(|&aspect| typeless.view_format(aspect) == Some(view.format))
                            .ok_or(Error::INVALID_ARGUMENT)?;
                        let end = view
                            .layer
                            .checked_add(view.layers)
                            .ok_or(Error::INVALID_ARGUMENT)?;
                        device.create_depth_shader_resource_view_at_layers(
                            &resource,
                            view.dim,
                            view.mip,
                            view.mips,
                            view.layer..end,
                            aspect,
                        )?
                    } else {
                        let format = view
                            .view_format(resource.format(), resource.storage.color_view_family())?;
                        let mut srv = device.create_shader_resource_view_with_layers(
                            &resource,
                            view.dim,
                            view.mip,
                            view.mips,
                            view.layer,
                            view.layers,
                        )?;
                        srv.reinterpret_color(format)?;
                        srv
                    };
                    Object::TextureSrv(srv)
                }
            }
            (DeviceMethod::CreateShaderResourceView, Object::Texture3D(resource)) => {
                let (mip, mips, format) = if desc == 0 {
                    let format = require_view_format(
                        host,
                        desc,
                        resource.desc().format,
                        resource.1.typeless_color,
                    )?;
                    (0, u32::MAX, format)
                } else {
                    let view = Srv::read(host, desc, allow_cube_array)?;
                    let format =
                        view.view_format(resource.desc().format, resource.1.typeless_color)?;
                    if view.dim != TextureDimension::D3 {
                        return Err(Error::INVALID_ARGUMENT);
                    }
                    (view.mip, view.mips, format)
                };
                let mut view = device.create_volume_shader_resource_view(&resource, mip, mips)?;
                view.reinterpret_color(format)?;
                Object::TextureSrv(view)
            }
            _ => return Err(Error::UNSUPPORTED),
        };
        self.publish_texture_interface(host, args[2], object, interface)
    }

    pub(super) fn texture_call(
        &mut self,
        host: &mut impl Host,
        object: Object,
        slot: u32,
        args: Arguments<'_>,
    ) -> Result<u64> {
        match (object, slot) {
            (Object::TextureUav(view), 3) => self.child_device(host, args, view.device()),
            (Object::TextureUav(view), 7) => {
                args.count(1)?;
                let object = match view.resource() {
                    TextureResource::Texture1D(texture) | TextureResource::Texture2D(texture) => {
                        Object::Texture2D(texture)
                    }
                    TextureResource::Texture3D(texture) => Object::Texture3D(texture),
                    TextureResource::Buffer(buffer) => Object::Buffer(buffer),
                };
                self.output(host, args[0], object, Interface::Resource)?;
                Ok(0)
            }
            (Object::TextureUav(view), 8 | 9) => {
                args.count(1)?;
                let dimension = view.dimension();
                let (base, count) =
                    if matches!(dimension, TextureDimension::D1 | TextureDimension::D2) {
                        (0, 0)
                    } else {
                        (view.first_layer(), view.layers())
                    };
                let words = [
                    raw_format(view.format())?,
                    uav_dimension(dimension)?,
                    view.mip_slice(),
                    base,
                    count,
                    0,
                ];
                let plane = if slot == 9 {
                    view_plane(&view.resource(), words[0], VideoView::UnorderedAccess)?
                } else {
                    0
                };
                write_view_desc(host, args[0], words, 5, slot == 9, false, plane)
            }
            (Object::Texture2D(texture), 3) => self.child_device(host, args, texture.device()),
            (Object::Texture2D(texture), 7) => {
                args.count(1)?;
                let interface = Object::Texture2D(texture).primary();
                memory::bytes(
                    host,
                    args[0],
                    &if interface == Interface::Texture1D {
                        2u32
                    } else {
                        3u32
                    }
                    .to_le_bytes(),
                )
            }
            (Object::Texture2D(texture), 10 | 11) => {
                args.count(1)?;
                let desc = texture.desc();
                let (usage, mut access) = encode_usage(buffer_usage(desc.usage));
                let layout = match &texture.storage {
                    TextureStorage::Owned(allocation) => {
                        if let Some(cpu) = allocation.default_cpu_access {
                            access = encode_cpu_access(cpu);
                        }
                        allocation.layout
                    }
                    _ => TextureLayout::Undefined,
                };
                let format = match texture.typeless_depth_format() {
                    Some(format) => format as u32,
                    None => texture
                        .storage
                        .color_family()
                        .map(|family| family.id)
                        .map_or_else(|| raw_format(desc.format), Ok)?,
                };
                let array = texture.array_size();
                let cube = u32::from(matches!(
                    texture.dimension(),
                    TextureDimension::Cube | TextureDimension::CubeArray
                )) * 4;
                let sharing = if texture.keyed_mutex().is_some() {
                    SHARED_KEYED_MUTEX
                } else {
                    u32::from(texture.shared_token().is_some()) * SHARED
                };
                let misc = cube
                    | sharing
                    | texture.shared_restriction_flags()
                    | (u32::from(texture.shares_nt_backing()) * SHARED_NTHANDLE)
                    | (u32::from(texture.is_gdi_compatible()) * GDI_COMPATIBLE)
                    | match &texture.storage {
                        TextureStorage::Owned(allocation) => {
                            (u32::from(allocation.guest_generate_mips == Some(true))
                                * GENERATE_MIPS)
                                | (u32::from(allocation.guest_resource_clamp) * RESOURCE_CLAMP)
                                | (u32::from(allocation.levels[0].tiled_resource().is_some())
                                    * TILED)
                        }
                        _ => 0,
                    };
                let misc = if texture.device().2.d3d10.is_some() {
                    (misc & (GENERATE_MIPS | SHARED | 4))
                        | (u32::from(misc & SHARED_KEYED_MUTEX != 0) * D3D10_KEYED_MUTEX)
                        | (u32::from(misc & GDI_COMPATIBLE != 0) * D3D10_GDI_COMPATIBLE)
                } else {
                    misc
                };
                let mut fields = if matches!(
                    texture.dimension(),
                    TextureDimension::D1 | TextureDimension::D1Array
                ) {
                    vec![
                        desc.width,
                        desc.mip_levels,
                        array,
                        format,
                        usage,
                        desc.bind.0,
                        access,
                        misc,
                    ]
                } else {
                    vec![
                        desc.width,
                        desc.height,
                        desc.mip_levels,
                        array,
                        format,
                        texture.sample_count(),
                        texture.sample_pattern() as u32,
                        usage,
                        desc.bind.0,
                        access,
                        misc,
                    ]
                };
                if slot == 11 {
                    fields.push(layout as u32);
                }
                memory::bytes(
                    host,
                    args[0],
                    &fields
                        .into_iter()
                        .flat_map(u32::to_le_bytes)
                        .collect::<Vec<_>>(),
                )
            }
            (Object::Texture3D(texture), 3) => self.child_device(host, args, texture.device()),
            (Object::Texture3D(_), 7) => {
                args.count(1)?;
                memory::bytes(host, args[0], &4u32.to_le_bytes())
            }
            (Object::Texture3D(texture), 10 | 11) => {
                args.count(1)?;
                let desc = texture.desc();
                let (usage, mut access) = encode_usage(buffer_usage(desc.usage));
                if let Some(cpu) = texture.1.default_cpu_access {
                    access = encode_cpu_access(cpu);
                }
                let fields = [
                    desc.width,
                    desc.height,
                    desc.depth,
                    desc.mip_levels,
                    texture
                        .1
                        .typeless_color
                        .map(|family| family.id)
                        .map_or_else(|| raw_format(desc.format), Ok)?,
                    usage,
                    desc.bind.0,
                    access,
                    (u32::from(texture.1.guest_generate_mips == Some(true)) * GENERATE_MIPS)
                        | (u32::from(texture.1.guest_resource_clamp) * RESOURCE_CLAMP)
                        | (u32::from(texture.1.levels[0].tiled_resource().is_some()) * TILED),
                    texture.1.layout as u32,
                ];
                let fields = &fields[..if slot == 11 { 10 } else { 9 }];
                memory::bytes(
                    host,
                    args[0],
                    &fields
                        .iter()
                        .flat_map(|word| word.to_le_bytes())
                        .collect::<Vec<_>>(),
                )
            }
            (Object::RenderTarget(view), 3) => self.child_device(host, args, view.device()),
            (Object::DepthStencil(view), 3) => self.child_device(host, args, view.device()),
            (Object::TextureSrv(view), 3) => self.child_device(host, args, view.device()),
            (Object::RenderTarget(view), 7) => {
                let object = match view.resource() {
                    TextureResource::Texture1D(texture) | TextureResource::Texture2D(texture) => {
                        Object::Texture2D(texture)
                    }
                    TextureResource::Texture3D(texture) => Object::Texture3D(texture),
                    TextureResource::Buffer(buffer) => Object::Buffer(buffer),
                };
                self.texture_resource(host, args, object)
            }
            (Object::RenderTarget(view), 8 | 9) => {
                args.count(1)?;
                if let Some(buffer) = view.1.buffer() {
                    let words = [
                        buffer.format as u32,
                        1,
                        buffer.target.offset / buffer.format.bytes_per_pixel(),
                        buffer.image.width(),
                        0,
                        0,
                    ];
                    return write_view_desc(host, args[0], words, 5, slot == 9, false, 0);
                }
                let (dimension, [a, b, c]) = attachment_words(&view.1, false);
                let format = raw_format(view.1.image().format())?;
                let words = [format, dimension, a, b, c, 0];
                let plane = if slot == 9 {
                    view_plane(&view.resource(), format, VideoView::RenderTarget)?
                } else {
                    0
                };
                write_view_desc(host, args[0], words, 5, slot == 9, false, plane)
            }
            (Object::DepthStencil(view), 7) => {
                self.texture_resource(host, args, Object::Texture2D(view.resource()))
            }
            (Object::DepthStencil(view), 8) => {
                args.count(1)?;
                let (dimension, [a, b, c]) = attachment_words(&view.1, true);
                let format = raw_format(view.1.image().format())?;
                if view.device().2.d3d10.is_some() {
                    let words = [format, dimension, a, b, c];
                    return memory::bytes(host, args[0], &words.map(u32::to_le_bytes).concat());
                }
                let words = [format, dimension, view.read_only().bits(), a, b, c];
                memory::bytes(host, args[0], &words.map(u32::to_le_bytes).concat())
            }
            (Object::TextureSrv(view), 8 | 9) => {
                args.count(1)?;
                let format = if let Some(format) = view.depth_view_format() {
                    format
                } else {
                    raw_format(view.1.levels()[0].format())?
                };
                let mip = view.most_detailed_mip();
                let levels = view.mip_levels();
                let layer = view.first_array_layer();
                let layers = view.array_size();
                let (dimension, data) = match view.dimension() {
                    TextureDimension::D1 => (2, [mip, levels, 0, 0]),
                    TextureDimension::D1Array => (3, [mip, levels, layer, layers]),
                    TextureDimension::D2 => (4, [mip, levels, 0, 0]),
                    TextureDimension::D2Array => (5, [mip, levels, layer, layers]),
                    TextureDimension::D2Ms => (6, [0; 4]),
                    TextureDimension::D2MsArray => (7, [layer, layers, 0, 0]),
                    TextureDimension::D3 => (8, [mip, levels, 0, 0]),
                    TextureDimension::Cube => (9, [mip, levels, 0, 0]),
                    TextureDimension::CubeArray => (10, [mip, levels, layer, layers / 6]),
                };
                let [a, b, c, d] = data;
                let words = [format, dimension, a, b, c, d, 0];
                let plane = if slot == 9 {
                    view_plane(&view.resource(), format, VideoView::Sampled)?
                } else {
                    0
                };
                write_view_desc(host, args[0], words, 6, slot == 9, true, plane)
            }
            (Object::TextureSrv(view), 7) => {
                let object = match view.resource() {
                    TextureResource::Texture1D(texture) | TextureResource::Texture2D(texture) => {
                        Object::Texture2D(texture)
                    }
                    TextureResource::Texture3D(texture) => Object::Texture3D(texture),
                    TextureResource::Buffer(buffer) => Object::Buffer(buffer),
                };
                self.texture_resource(host, args, object)
            }
            _ => Err(super::NOT_IMPLEMENTED),
        }
    }

    fn texture_resource(
        &mut self,
        host: &mut impl Host,
        args: Arguments<'_>,
        object: Object,
    ) -> Result<u64> {
        args.count(1)?;
        self.output(host, args[0], object, Interface::Resource)?;
        Ok(0)
    }
}

fn plane_word(shader_resource: bool, dimension: u32) -> Option<usize> {
    match (shader_resource, dimension) {
        (true, 4) => Some(4),
        (true, 5) => Some(6),
        (false, 4) => Some(3),
        (false, 5) => Some(5),
        _ => None,
    }
}

fn validate_view_plane(
    host: &impl Host,
    address: u64,
    method: DeviceMethod,
    object: &Object,
) -> Result<()> {
    let mut bytes = [0; 28];
    let kind = match method {
        DeviceMethod::CreateShaderResourceView => {
            bytes = memory::read(host, address)?;
            VideoView::Sampled
        }
        DeviceMethod::CreateUnorderedAccessView => {
            bytes[..24].copy_from_slice(&memory::read::<24>(host, address)?);
            VideoView::UnorderedAccess
        }
        DeviceMethod::CreateRenderTargetView => {
            bytes[..24].copy_from_slice(&memory::read::<24>(host, address)?);
            VideoView::RenderTarget
        }
        _ => unreachable!(),
    };
    let dimension = memory::at_u32(&bytes, 4);
    if let Some(word) = plane_word(kind == VideoView::Sampled, dimension) {
        let Object::Texture2D(texture) = object else {
            return Err(Error::INVALID_ARGUMENT);
        };
        let plane = view_plane(
            &TextureResource::Texture2D(texture.clone()),
            memory::at_u32(&bytes, 0),
            kind,
        )?;
        if memory::at_u32(&bytes, word * 4) != plane {
            return Err(Error::INVALID_ARGUMENT);
        }
    }
    Ok(())
}

fn view_plane(resource: &TextureResource, raw: u32, kind: VideoView) -> Result<u32> {
    let TextureResource::Texture2D(texture) = resource else {
        return Ok(0);
    };
    if let PixelFormat::Video(video) = texture.format() {
        return video
            .plane_for_view(format(raw)?, kind)
            .map(|(plane, _)| plane as u32)
            .ok_or(Error::INVALID_ARGUMENT);
    }
    Ok(u32::from(texture.typeless_depth_format().is_some_and(
        |family| family.view_format(TextureAspect::Stencil) == Some(raw),
    )))
}

fn write_view_desc<const N: usize>(
    host: &mut impl Host,
    address: u64,
    mut words: [u32; N],
    base_words: usize,
    versioned: bool,
    shader_resource: bool,
    plane: u32,
) -> Result<u64> {
    if versioned && let Some(word) = plane_word(shader_resource, words[1]) {
        words[word] = plane;
    }
    let bytes = words.map(u32::to_le_bytes);
    memory::bytes(
        host,
        address,
        bytes[..if versioned { N } else { base_words }].as_flattened(),
    )
}

#[derive(Clone, Copy)]
struct Two {
    desc: Texture2DDesc,
    layers: u32,
    samples: u32,
    pattern: SamplePattern,
    misc: u32,
    typeless_depth: Option<DepthTextureFormat>,
    typeless_color: Option<ColorFamily>,
}

enum Descriptor {
    One(
        Texture1DDesc,
        Option<DepthTextureFormat>,
        u32,
        Option<ColorFamily>,
    ),
    Two(Two),
    Three(Texture3DDesc, u32, Option<ColorFamily>),
}

struct InitialData {
    bytes: Vec<u8>,
    row_pitch: u32,
    slice_pitch: u32,
}

type Initial = Vec<InitialData>;

impl Descriptor {
    fn options(&self) -> (u32, TextureBind, TextureUsage, u32) {
        match self {
            Self::One(desc, _, flags, _) => (*flags, desc.bind, desc.usage, 1),
            Self::Two(two) => (two.misc, two.desc.bind, two.desc.usage, two.samples),
            Self::Three(desc, flags, _) => (*flags, desc.bind, desc.usage, 1),
        }
    }

    fn resource_clamp(&self) -> Result<bool> {
        let (flags, bind, _, samples) = self.options();
        let requested = flags & RESOURCE_CLAMP != 0;
        if requested && (samples != 1 || !bind.contains(TextureBind::SHADER_RESOURCE)) {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(requested)
    }

    fn generate_mips(&self) -> Result<bool> {
        let (flags, bind, usage, samples) = self.options();
        if flags & GENERATE_MIPS == 0 {
            return Ok(false);
        }
        if samples != 1
            || usage != TextureUsage::Default
            || !bind.contains(TextureBind::RENDER_TARGET | TextureBind::SHADER_RESOURCE)
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(true)
    }

    fn depth_family(&self) -> Option<DepthTextureFormat> {
        match self {
            Self::One(_, depth, _, _) => *depth,
            Self::Two(two) => two.typeless_depth,
            Self::Three(..) => None,
        }
    }

    fn is_staging(&self) -> bool {
        let usage = match self {
            Self::One(desc, ..) => desc.usage,
            Self::Two(two) => two.desc.usage,
            Self::Three(desc, ..) => desc.usage,
        };
        matches!(usage, TextureUsage::Staging(_))
    }

    fn color_family(&self) -> Option<ColorFamily> {
        match self {
            Self::One(_, _, _, color) | Self::Three(_, _, color) => *color,
            Self::Two(two) => two.typeless_color,
        }
    }

    fn initial_data(&self, host: &impl Host, address: u64) -> Result<Option<Initial>> {
        if address == 0 {
            return Ok(None);
        }
        let (size, layers, mips, format, volume, samples) = match self {
            Self::One(desc, _, _, _) => (
                [desc.width, 1, 1],
                desc.array_size,
                desc.mip_levels,
                desc.format,
                false,
                1,
            ),
            Self::Two(Two {
                desc,
                layers,
                samples,
                ..
            }) => (
                [desc.width, desc.height, 1],
                *layers,
                desc.mip_levels,
                desc.format,
                false,
                *samples,
            ),
            Self::Three(desc, _, _) => (
                [desc.width, desc.height, desc.depth],
                1,
                desc.mip_levels,
                desc.format,
                true,
                1,
            ),
        };
        if size.contains(&0) || !(1..=2048).contains(&layers) || samples != 1 {
            return Err(Error::INVALID_ARGUMENT);
        }
        let full_chain = u32::BITS - size.into_iter().max().unwrap().leading_zeros();
        let mips = if mips == 0 { full_chain } else { mips };
        if mips > full_chain {
            return Err(Error::INVALID_ARGUMENT);
        }
        let pointer = memory::pointer_bytes(host);
        let stride = pointer + 8;
        let descs = memory::read_vec(host, address, layers as usize * mips as usize * stride)?;
        let mut levels = Vec::with_capacity(layers as usize * mips as usize);
        for (index, desc) in descs.chunks_exact(stride).enumerate() {
            let mip = index as u32 % mips;
            let [width, height, depth] = size.map(|x| (x >> mip).max(1));
            if let PixelFormat::Video(format) = format {
                let pitch = memory::at_u32(desc, pointer);
                let size = format
                    .data_size(width, height, pitch)
                    .ok_or(Error::INVALID_ARGUMENT)?;
                let data =
                    memory::read_vec(host, memory::at_pointer(host, desc, 0), size as usize)?;
                levels.push(InitialData {
                    bytes: data,
                    row_pitch: pitch,
                    slice_pitch: size,
                });
                continue;
            }
            let row = format.row_bytes(width).ok_or(Error::INVALID_ARGUMENT)?;
            let rows = format.rows(height);
            let supplied_row = memory::at_u32(desc, pointer);
            let row_pitch = if matches!(self, Self::One(..)) {
                row
            } else {
                supplied_row
            };
            let minimum_slice = row_pitch
                .checked_mul(rows - 1)
                .and_then(|n| n.checked_add(row))
                .ok_or(Error::INVALID_ARGUMENT)?;
            let slice_pitch = if volume {
                memory::at_u32(desc, pointer + 4)
            } else {
                minimum_slice
            };
            if row_pitch < row || (depth > 1 && slice_pitch < minimum_slice) {
                return Err(Error::INVALID_ARGUMENT);
            }
            let len = (slice_pitch as usize)
                .checked_mul((depth - 1) as usize)
                .and_then(|n| n.checked_add(minimum_slice as usize))
                .ok_or(Error::INVALID_ARGUMENT)?;
            let data = memory::read_vec(host, memory::at_pointer(host, desc, 0), len)?;
            levels.push(InitialData {
                bytes: data,
                row_pitch,
                slice_pitch,
            });
        }
        Ok(Some(levels))
    }
}

fn rows(data: &Initial) -> Vec<TextureData<'_>> {
    data.iter()
        .map(|data| TextureData {
            bytes: &data.bytes,
            row_pitch: data.row_pitch,
        })
        .collect()
}

fn validate_d3d10_texture(misc: u32, bind: u32) -> Result<u32> {
    if misc & !(GENERATE_MIPS | SHARED | 4 | D3D10_KEYED_MUTEX | D3D10_GDI_COMPATIBLE) != 0
        || bind & !0x7f != 0
    {
        return Err(Error::INVALID_ARGUMENT);
    }
    Ok((misc & (GENERATE_MIPS | SHARED | 4))
        | (u32::from(misc & D3D10_KEYED_MUTEX != 0) * SHARED_KEYED_MUTEX)
        | (u32::from(misc & D3D10_GDI_COMPATIBLE != 0) * GDI_COMPATIBLE))
}

fn read_1d(host: &impl Host, address: u64, legacy: bool) -> Result<Descriptor> {
    let bytes = memory::read::<32>(host, address)?;
    let word = |offset| memory::at_u32(&bytes, offset);
    let misc = if legacy {
        validate_d3d10_texture(word(28), word(20))?
    } else {
        word(28)
    };
    if misc & !(GENERATE_MIPS | RESOURCE_CLAMP) != 0 {
        return Err(Error::UNSUPPORTED);
    }
    let bind = TextureBind(word(20));
    let usage = texture_usage(decode_usage(word(16), word(24))?);
    let color = color_family(word(12), bind);
    let typeless = color
        .is_none()
        .then(|| depth_family(word(12), usage))
        .flatten();
    Ok(Descriptor::One(
        Texture1DDesc {
            width: word(0),
            mip_levels: word(4),
            array_size: word(8),
            format: match typeless {
                Some(depth) => depth.pixel_format(),
                None => color
                    .map(ColorFamily::storage_format)
                    .map_or_else(|| format(word(12)), Ok)?,
            },
            usage,
            bind,
        },
        typeless,
        misc,
        color,
    ))
}

fn read_2d(host: &impl Host, address: u64, legacy: bool, mappable_default: bool) -> Result<Two> {
    let bytes = memory::read::<44>(host, address)?;
    let word = |offset| memory::at_u32(&bytes, offset);
    let misc = if legacy {
        validate_d3d10_texture(word(40), word(32))?
    } else {
        word(40)
    };
    if misc & SHARED_KEYED_MUTEX != 0 && misc & (SHARED | GDI_COMPATIBLE) != 0 {
        return Err(Error::INVALID_ARGUMENT);
    }
    if misc & SHARED_NTHANDLE != 0 && misc & SHARED_KEYED_MUTEX == 0 {
        return Err(Error::INVALID_ARGUMENT);
    }
    if misc & SHARED_RESOURCE_RESTRICTIONS != 0 && misc & (SHARED | SHARED_KEYED_MUTEX) == 0 {
        return Err(Error::INVALID_ARGUMENT);
    }
    if misc
        & !(4
            | GENERATE_MIPS
            | SHARED
            | RESOURCE_CLAMP
            | NT_KEYED
            | GDI_COMPATIBLE
            | RESTRICTED_CONTENT
            | SHARED_RESOURCE_RESTRICTIONS
            | TILED)
        != 0
    {
        return Err(Error::UNSUPPORTED);
    }
    if misc & RESTRICTED_CONTENT != 0 {
        return Err(Error::UNSUPPORTED);
    }
    let samples = word(20);
    let pattern = SamplePattern::from_quality(word(24)).ok_or(Error::INVALID_ARGUMENT)?;
    let bind = TextureBind(word(32));
    let usage = texture_usage(decode_usage(
        word(28),
        if mappable_default { 0 } else { word(36) },
    )?);
    if misc & GDI_COMPATIBLE != 0
        && (misc & (4 | GENERATE_MIPS | RESOURCE_CLAMP) != 0
            || !matches!(word(16), 87 | 90 | 91)
            || word(8) != 1
            || word(12) != 1
            || samples != 1
            || pattern != SamplePattern::Default
            || usage != TextureUsage::Default
            || !bind.contains(TextureBind::RENDER_TARGET))
    {
        return Err(Error::INVALID_ARGUMENT);
    }
    let color = color_family(word(16), bind);
    let typeless = color
        .is_none()
        .then(|| depth_family(word(16), usage))
        .flatten();
    Ok(Two {
        desc: Texture2DDesc {
            width: word(0),
            height: word(4),
            mip_levels: word(8),
            format: match typeless {
                Some(depth) => depth.pixel_format(),
                None => color
                    .map(ColorFamily::storage_format)
                    .map_or_else(|| format(word(16)), Ok)?,
            },
            usage,
            bind,
        },
        layers: word(12),
        samples,
        pattern,
        misc,
        typeless_depth: typeless,
        typeless_color: color,
    })
}

fn read_3d(
    host: &impl Host,
    address: u64,
    legacy: bool,
    mappable_default: bool,
) -> Result<Descriptor> {
    let bytes = memory::read::<36>(host, address)?;
    let word = |offset| memory::at_u32(&bytes, offset);
    let misc = if legacy {
        validate_d3d10_texture(word(32), word(24))?
    } else {
        word(32)
    };
    if misc & !(GENERATE_MIPS | RESOURCE_CLAMP | TILED) != 0 {
        return Err(Error::UNSUPPORTED);
    }
    let bind = TextureBind(word(24));
    let color = color_family(word(16), bind);
    Ok(Descriptor::Three(
        Texture3DDesc {
            width: word(0),
            height: word(4),
            depth: word(8),
            mip_levels: word(12),
            format: color
                .map(ColorFamily::storage_format)
                .map_or_else(|| format(word(16)), Ok)?,
            usage: texture_usage(decode_usage(
                word(20),
                if mappable_default { 0 } else { word(28) },
            )?),
            bind,
        },
        misc,
        color,
    ))
}

fn versioned_texture_fields(
    host: &impl Host,
    device: &Device,
    interface: Option<Interface>,
    address: u64,
) -> Result<(TextureLayout, Option<CpuAccess>)> {
    let [usage, access, misc, layout] = match interface {
        None => return Ok((TextureLayout::Undefined, None)),
        Some(Interface::Texture2D1) => {
            let bytes = memory::read::<48>(host, address)?;
            [28, 36, 40, 44].map(|offset| memory::at_u32(&bytes, offset))
        }
        Some(Interface::Texture3D1) => {
            let bytes = memory::read::<40>(host, address)?;
            [20, 28, 32, 36].map(|offset| memory::at_u32(&bytes, offset))
        }
        _ => unreachable!(),
    };
    if misc & HW_PROTECTED != 0 {
        return Err(Error::UNSUPPORTED);
    }
    let layout = match layout {
        0 => TextureLayout::Undefined,
        1 => TextureLayout::RowMajor,
        2 => return Err(Error::UNSUPPORTED),
        _ => return Err(Error::INVALID_ARGUMENT),
    };
    let access = if usage == 0 && access != 0 {
        if misc != 0 {
            return Err(Error::INVALID_ARGUMENT);
        }
        if !device.supports_default_resource_mapping() {
            return Err(Error::UNSUPPORTED);
        }
        Some(decode_cpu_access(access)?)
    } else {
        None
    };
    Ok((layout, access))
}

fn depth_family(format: u32, usage: TextureUsage) -> Option<DepthTextureFormat> {
    if matches!(usage, TextureUsage::Staging(_)) {
        DepthTextureFormat::from_staging_dxgi(format)
    } else {
        DepthTextureFormat::from_dxgi(format)
    }
}

fn color_family(format: u32, bind: TextureBind) -> Option<ColorFamily> {
    if bind.contains(TextureBind::DEPTH_STENCIL) {
        None
    } else {
        ColorFamily::from_dxgi(format)
    }
}

fn require_view_format(
    host: &impl Host,
    address: u64,
    storage: PixelFormat,
    family: Option<ColorFamily>,
) -> Result<PixelFormat> {
    view_format(read_view_format(host, address)?, storage, family)
}

fn read_view_format(host: &impl Host, address: u64) -> Result<u32> {
    if address == 0 {
        Ok(0)
    } else {
        memory::read(host, address).map(u32::from_le_bytes)
    }
}

fn view_format(
    requested: u32,
    storage: PixelFormat,
    family: Option<ColorFamily>,
) -> Result<PixelFormat> {
    if matches!(storage, PixelFormat::Video(_)) {
        if requested == 0 {
            return Err(Error::INVALID_ARGUMENT);
        }
        format(requested)
    } else if let Some(family) = family {
        family.view_format(requested)
    } else if requested == 0 || requested == raw_format(storage)? {
        Ok(storage)
    } else {
        Err(Error::UNSUPPORTED)
    }
}

fn attachment(
    host: &impl Host,
    address: u64,
    resource: &Texture2D,
    depth: bool,
) -> Result<(u32, Range<u32>, TextureDimension, DepthReadOnly)> {
    let typeless = depth && resource.typeless_depth_format().is_some();
    if address == 0 {
        if typeless {
            return Err(Error::INVALID_ARGUMENT);
        }
        return Ok((
            0,
            0..resource.array_size(),
            resource.storage.attachment_dimension(),
            DepthReadOnly::default(),
        ));
    }
    let (flags, offset, bytes) = if depth && resource.device().2.d3d10.is_none() {
        let bytes = memory::read::<24>(host, address)?;
        (memory::at_u32(&bytes, 8), 12, bytes)
    } else {
        let mut bytes = [0; 24];
        bytes[..20].copy_from_slice(&memory::read::<20>(host, address)?);
        (0, 8, bytes)
    };
    let word = |offset| memory::at_u32(&bytes, offset);
    let format = raw_format(resource.format())?;
    if typeless && word(0) != format {
        return Err(Error::INVALID_ARGUMENT);
    }
    if word(0) != 0
        && word(0) != format
        && !matches!(resource.format(), PixelFormat::Video(_))
        && (depth || resource.storage.color_view_family().is_none())
    {
        return Err(Error::UNSUPPORTED);
    }
    let flags = DepthReadOnly::from_bits(flags).ok_or(Error::INVALID_ARGUMENT)?;
    use TextureDimension as D;
    let (dimension, mip, first, count) = match word(4).checked_sub(u32::from(!depth)) {
        Some(1) => (D::D1, word(offset), 0, 1),
        Some(2) => (D::D1Array, word(offset), word(offset + 4), word(offset + 8)),
        Some(3) => (D::D2, word(offset), 0, 1),
        Some(4) => (D::D2Array, word(offset), word(offset + 4), word(offset + 8)),
        Some(5) => (D::D2Ms, 0, 0, 1),
        Some(6) => (D::D2MsArray, 0, word(offset), word(offset + 4)),
        _ => return Err(Error::INVALID_ARGUMENT),
    };
    let end = first.checked_add(count).ok_or(Error::INVALID_ARGUMENT)?;
    Ok((mip, first..end, dimension, flags))
}

fn attachment_words(view: &AttachmentState, depth: bool) -> (u32, [u32; 3]) {
    let first = view.layers.start;
    let count = view.layers.end - first;
    let mip = view.mip;
    use TextureDimension as D;
    let (kind, data) = match view.dimension {
        D::D1 => (1, [mip, 0, 0]),
        D::D1Array => (2, [mip, first, count]),
        D::D2 => (3, [mip, 0, 0]),
        D::D2Array => (4, [mip, first, count]),
        D::D2Ms => (5, [0; 3]),
        D::D2MsArray => (6, [first, count, 0]),
        D::D3 if !depth => (7, [mip, first, count]),
        _ => unreachable!("attachment dimension was normalized"),
    };
    (kind + u32::from(!depth), data)
}

struct Srv {
    format: u32,
    dim: TextureDimension,
    mip: u32,
    mips: u32,
    layer: u32,
    layers: u32,
}

impl Srv {
    fn read(host: &impl Host, address: u64, allow_cube_array: bool) -> Result<Self> {
        let bytes = memory::read::<24>(host, address)?;
        let word = |offset| memory::at_u32(&bytes, offset);
        let (dim, mip, mips, layer, layers) = match word(4) {
            2 => (TextureDimension::D1, word(8), word(12), 0, 1),
            3 => (
                TextureDimension::D1Array,
                word(8),
                word(12),
                word(16),
                word(20),
            ),
            4 => (TextureDimension::D2, word(8), word(12), 0, 1),
            5 => (
                TextureDimension::D2Array,
                word(8),
                word(12),
                word(16),
                word(20),
            ),
            6 => (TextureDimension::D2Ms, 0, 1, 0, 1),
            7 => (TextureDimension::D2MsArray, 0, 1, word(8), word(12)),
            8 => (TextureDimension::D3, word(8), word(12), 0, 1),
            9 => (TextureDimension::Cube, word(8), word(12), 0, 6),
            10 if allow_cube_array => (
                TextureDimension::CubeArray,
                word(8),
                word(12),
                word(16),
                word(20).checked_mul(6).ok_or(Error::INVALID_ARGUMENT)?,
            ),
            10 => return Err(Error::INVALID_ARGUMENT),
            _ => return Err(Error::UNSUPPORTED),
        };
        Ok(Self {
            format: word(0),
            dim,
            mip,
            mips,
            layer,
            layers,
        })
    }

    fn view_format(
        &self,
        storage: PixelFormat,
        family: Option<ColorFamily>,
    ) -> Result<PixelFormat> {
        view_format(self.format, storage, family)
    }
}

fn texture_usage(usage: BufferUsage) -> TextureUsage {
    match usage {
        BufferUsage::Default => TextureUsage::Default,
        BufferUsage::Immutable => TextureUsage::Immutable,
        BufferUsage::Dynamic => TextureUsage::Dynamic,
        BufferUsage::Staging(access) => TextureUsage::Staging(access),
    }
}

fn buffer_usage(usage: TextureUsage) -> BufferUsage {
    match usage {
        TextureUsage::Default => BufferUsage::Default,
        TextureUsage::Immutable => BufferUsage::Immutable,
        TextureUsage::Dynamic => BufferUsage::Dynamic,
        TextureUsage::Staging(access) => BufferUsage::Staging(access),
    }
}

pub(super) fn format(value: u32) -> Result<PixelFormat> {
    queries::TEXTURE_FORMATS
        .iter()
        .find_map(|(raw, format)| (*raw == value).then_some(*format))
        .ok_or(Error::UNSUPPORTED)
}

pub(super) fn raw_format(value: PixelFormat) -> Result<u32> {
    queries::TEXTURE_FORMATS
        .iter()
        .find_map(|(raw, format)| (*format == value).then_some(*raw))
        .ok_or(Error::UNSUPPORTED)
}

fn uav_texture_dimension(dimension: TextureDimension) -> TextureDimension {
    match dimension {
        TextureDimension::Cube | TextureDimension::CubeArray => TextureDimension::D2Array,
        dimension => dimension,
    }
}

fn uav_dimension(dimension: TextureDimension) -> Result<u32> {
    match dimension {
        TextureDimension::D1 => Ok(2),
        TextureDimension::D1Array => Ok(3),
        TextureDimension::D2 => Ok(4),
        TextureDimension::D2Array => Ok(5),
        TextureDimension::D3 => Ok(8),
        _ => Err(Error::UNSUPPORTED),
    }
}

fn read_uav_desc(
    host: &impl Host,
    address: u64,
    dimension: TextureDimension,
) -> Result<(u32, u32, u32, u32)> {
    let bytes = memory::read::<20>(host, address)?;
    let word = |offset| memory::at_u32(&bytes, offset);
    if word(0) == 0 || word(4) != uav_dimension(dimension)? {
        return Err(Error::INVALID_ARGUMENT);
    }
    match dimension {
        TextureDimension::D1 | TextureDimension::D2 => Ok((word(0), word(8), 0, 1)),
        _ => Ok((word(0), word(8), word(12), word(16))),
    }
}
