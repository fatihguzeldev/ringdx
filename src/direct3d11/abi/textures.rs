use super::{
    DeviceMethod, Error, Host, Interface, Object, Process, Result,
    invoke::{decode_usage, encode_usage},
    memory::{self, Arguments},
};
use crate::{
    direct3d11::{
        BufferUsage, DepthTextureFormat, Device, Texture1DDesc, Texture2DDesc, Texture3DDesc,
        TextureBind, TextureData, TextureResource, TextureUsage, VolumeData, queries,
    },
    graphics::{
        PixelFormat,
        modern::{DepthReadOnly, SamplePattern, TextureAspect, TextureDimension},
    },
};

impl Process {
    pub(super) fn create_texture(
        &mut self,
        host: &mut impl Host,
        device: &Device,
        method: DeviceMethod,
        args: Arguments<'_>,
    ) -> Result<u64> {
        args.count(3)?;
        let descriptor = match method {
            DeviceMethod::CreateTexture1D => read_1d(host, args[0])?,
            DeviceMethod::CreateTexture2D => Descriptor::Two(read_2d(host, args[0])?),
            DeviceMethod::CreateTexture3D => Descriptor::Three(read_3d(host, args[0])?),
            _ => unreachable!(),
        };
        if args[1] != 0
            && matches!(
                &descriptor,
                Descriptor::One(_, true)
                    | Descriptor::Two(Two {
                        typeless_depth: true,
                        ..
                    })
            )
        {
            return Err(Error::UNSUPPORTED);
        }
        let initial = descriptor.initial_data(host, args[1])?;
        let texture = match descriptor {
            Descriptor::One(desc, true) => {
                Object::Texture2D(device.create_typeless_depth_texture_1d(desc)?)
            }
            Descriptor::One(desc, false) => Object::Texture2D(
                device.create_texture_1d(desc, initial.as_ref().map(rows).as_deref())?,
            ),
            Descriptor::Two(Two {
                desc,
                layers,
                samples,
                pattern,
                misc,
                typeless_depth,
            }) => {
                if typeless_depth {
                    if misc & !4 != 0 {
                        return Err(Error::UNSUPPORTED);
                    }
                    let texture = device.create_typeless_depth_texture_2d_with_pattern(
                        desc,
                        samples,
                        layers,
                        misc == 4,
                        pattern,
                    )?;
                    return self.publish_texture(host, args[2], Object::Texture2D(texture));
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
            Descriptor::Three(desc) => {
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
        self.publish_texture(host, args[2], texture)
    }

    fn publish_texture(
        &mut self,
        host: &mut impl Host,
        address: u64,
        object: Object,
    ) -> Result<u64> {
        if address == 0 {
            return Ok(1);
        }
        let interface = object.primary();
        self.output(host, address, object, interface)?;
        Ok(0)
    }

    pub(super) fn create_texture_view(
        &mut self,
        host: &mut impl Host,
        device: &Device,
        method: DeviceMethod,
        args: Arguments<'_>,
    ) -> Result<u64> {
        args.count(3)?;
        let resource = self.get(host, args[0], Interface::Resource)?;
        let desc = args[1];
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
                    let (mip, base, count) =
                        read_uav_desc(host, desc, resource.format(), dimension)?;
                    let end = if count == u32::MAX {
                        resource.array_size()
                    } else {
                        base.checked_add(count).ok_or(Error::INVALID_ARGUMENT)?
                    };
                    Object::TextureUav(device.create_texture_unordered_access_view_at_layers(
                        &resource,
                        mip,
                        base..end,
                    )?)
                }
            }
            (DeviceMethod::CreateUnorderedAccessView, Object::Texture3D(resource)) => {
                let (mip, base, count) = if desc == 0 {
                    (0, 0, u32::MAX)
                } else {
                    read_uav_desc(host, desc, resource.desc().format, TextureDimension::D3)?
                };
                Object::TextureUav(
                    device.create_volume_unordered_access_view(&resource, mip, base, count)?,
                )
            }
            (DeviceMethod::CreateRenderTargetView, Object::Texture2D(resource)) => {
                let dimension = resource.dimension();
                let (mip, layer, _) = if desc == 0 {
                    if dimension == TextureDimension::D2MsArray {
                        return Err(Error::UNSUPPORTED);
                    }
                    (0, 0, DepthReadOnly::default())
                } else {
                    attachment(host, desc, resource.format(), false, dimension, false)?
                };
                Object::RenderTarget(
                    device.create_render_target_view_at_layer(&resource, mip, layer)?,
                )
            }
            (DeviceMethod::CreateDepthStencilView, Object::Texture2D(resource)) => {
                let typeless = resource.typeless_depth_format();
                let (mip, layer, read_only) = if desc == 0 {
                    if typeless.is_some() {
                        return Err(Error::INVALID_ARGUMENT);
                    }
                    if resource.dimension() == TextureDimension::D2MsArray {
                        return Err(Error::UNSUPPORTED);
                    }
                    (0, 0, DepthReadOnly::default())
                } else {
                    attachment(
                        host,
                        desc,
                        resource.format(),
                        true,
                        resource.dimension(),
                        typeless.is_some(),
                    )?
                };
                Object::DepthStencil(
                    device.create_depth_stencil_view_at_layer(&resource, mip, layer, read_only)?,
                )
            }
            (DeviceMethod::CreateShaderResourceView, Object::Texture2D(resource)) => {
                if desc == 0 {
                    Object::TextureSrv(device.create_shader_resource_view(
                        &resource,
                        0,
                        u32::MAX,
                    )?)
                } else {
                    let view = Srv::read(host, desc)?;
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
                        view.require_format(resource.format())?;
                        device.create_shader_resource_view_at_layers(
                            &resource,
                            view.dim,
                            view.mip,
                            view.mips,
                            view.layer,
                            view.layers,
                        )?
                    };
                    Object::TextureSrv(srv)
                }
            }
            (DeviceMethod::CreateShaderResourceView, Object::Texture3D(resource)) => {
                let (mip, mips) = if desc == 0 {
                    (0, u32::MAX)
                } else {
                    let view = Srv::read(host, desc)?;
                    view.require_format(resource.desc().format)?;
                    if view.dim != TextureDimension::D3 {
                        return Err(Error::INVALID_ARGUMENT);
                    }
                    (view.mip, view.mips)
                };
                Object::TextureSrv(device.create_volume_shader_resource_view(&resource, mip, mips)?)
            }
            _ => return Err(Error::UNSUPPORTED),
        };
        self.publish_texture(host, args[2], object)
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
                };
                self.output(host, args[0], object, Interface::Resource)?;
                Ok(0)
            }
            (Object::TextureUav(view), 8) => {
                args.count(1)?;
                let format = match view.resource() {
                    TextureResource::Texture1D(texture) | TextureResource::Texture2D(texture) => {
                        texture.format()
                    }
                    TextureResource::Texture3D(texture) => texture.desc().format,
                };
                let dimension = view.dimension();
                let (base, count) =
                    if matches!(dimension, TextureDimension::D1 | TextureDimension::D2) {
                        (0, 0)
                    } else {
                        (view.first_layer(), view.layers())
                    };
                let words = [
                    raw_format(format)?,
                    uav_dimension(dimension)?,
                    view.mip_slice(),
                    base,
                    count,
                ];
                memory::bytes(host, args[0], &words.map(u32::to_le_bytes).concat())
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
            (Object::Texture2D(texture), 10) => {
                args.count(1)?;
                let desc = texture.desc();
                let (usage, access) = encode_usage(buffer_usage(desc.usage));
                let format = match texture.typeless_depth_format() {
                    Some(format) => format as u32,
                    None => raw_format(desc.format)?,
                };
                let array = texture.array_size();
                let misc = u32::from(matches!(
                    texture.dimension(),
                    TextureDimension::Cube | TextureDimension::CubeArray
                )) * 4;
                let fields = if matches!(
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
            (Object::Texture3D(texture), 10) => {
                args.count(1)?;
                let desc = texture.desc();
                let (usage, access) = encode_usage(buffer_usage(desc.usage));
                let fields = [
                    desc.width,
                    desc.height,
                    desc.depth,
                    desc.mip_levels,
                    raw_format(desc.format)?,
                    usage,
                    desc.bind.0,
                    access,
                    0,
                ];
                memory::bytes(host, args[0], &fields.map(u32::to_le_bytes).concat())
            }
            (Object::RenderTarget(view), 3) => self.child_device(host, args, view.device()),
            (Object::DepthStencil(view), 3) => self.child_device(host, args, view.device()),
            (Object::TextureSrv(view), 3) => self.child_device(host, args, view.device()),
            (Object::RenderTarget(view), 7) => {
                self.texture_resource(host, args, Object::Texture2D(view.resource()))
            }
            (Object::RenderTarget(view), 8) => {
                args.count(1)?;
                let texture = view.resource();
                let (dimension, data) = match texture.dimension() {
                    TextureDimension::D1 => (2, [view.1.mip, 0, 0]),
                    TextureDimension::D1Array => (3, [view.1.mip, view.1.layer, 1]),
                    TextureDimension::D2 => (4, [view.1.mip, 0, 0]),
                    TextureDimension::D2Array
                    | TextureDimension::Cube
                    | TextureDimension::CubeArray => (5, [view.1.mip, view.1.layer, 1]),
                    TextureDimension::D2Ms => (6, [0; 3]),
                    TextureDimension::D2MsArray => (7, [view.1.layer, 1, 0]),
                    TextureDimension::D3 => unreachable!("Texture2D RTV cannot reference a volume"),
                };
                let [a, b, c] = data;
                let words = [raw_format(texture.format())?, dimension, a, b, c];
                memory::bytes(host, args[0], &words.map(u32::to_le_bytes).concat())
            }
            (Object::DepthStencil(view), 7) => {
                self.texture_resource(host, args, Object::Texture2D(view.resource()))
            }
            (Object::DepthStencil(view), 8) => {
                args.count(1)?;
                let texture = view.resource();
                let (dimension, data) = match texture.dimension() {
                    TextureDimension::D1 => (1, [view.1.mip, 0, 0]),
                    TextureDimension::D1Array => (2, [view.1.mip, view.1.layer, 1]),
                    TextureDimension::D2Array
                    | TextureDimension::Cube
                    | TextureDimension::CubeArray => (4, [view.1.mip, view.1.layer, 1]),
                    TextureDimension::D2Ms => (5, [0; 3]),
                    TextureDimension::D2MsArray => (6, [view.1.layer, 1, 0]),
                    _ => (3, [view.1.mip, 0, 0]),
                };
                let [a, b, c] = data;
                let words = [
                    raw_format(texture.format())?,
                    dimension,
                    view.read_only().bits(),
                    a,
                    b,
                    c,
                ];
                memory::bytes(host, args[0], &words.map(u32::to_le_bytes).concat())
            }
            (Object::TextureSrv(view), 8) => {
                args.count(1)?;
                let format = if let Some(format) = view.depth_view_format() {
                    format
                } else {
                    raw_format(match view.resource() {
                        TextureResource::Texture1D(texture)
                        | TextureResource::Texture2D(texture) => texture.format(),
                        TextureResource::Texture3D(texture) => texture.desc().format,
                    })?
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
                let words = [format, dimension, a, b, c, d];
                memory::bytes(host, args[0], &words.map(u32::to_le_bytes).concat())
            }
            (Object::TextureSrv(view), 7) => {
                let object = match view.resource() {
                    TextureResource::Texture1D(texture) | TextureResource::Texture2D(texture) => {
                        Object::Texture2D(texture)
                    }
                    TextureResource::Texture3D(texture) => Object::Texture3D(texture),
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

#[derive(Clone, Copy)]
struct Two {
    desc: Texture2DDesc,
    layers: u32,
    samples: u32,
    pattern: SamplePattern,
    misc: u32,
    typeless_depth: bool,
}

enum Descriptor {
    One(Texture1DDesc, bool),
    Two(Two),
    Three(Texture3DDesc),
}

struct InitialData {
    bytes: Vec<u8>,
    row_pitch: u32,
    slice_pitch: u32,
}

type Initial = Vec<InitialData>;

impl Descriptor {
    fn initial_data(&self, host: &impl Host, address: u64) -> Result<Option<Initial>> {
        if address == 0 {
            return Ok(None);
        }
        let (size, layers, mips, format, volume, samples) = match self {
            Self::One(desc, _) => (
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
            Self::Three(desc) => (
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

fn read_1d(host: &impl Host, address: u64) -> Result<Descriptor> {
    let bytes = memory::read::<32>(host, address)?;
    let word = |offset| memory::at_u32(&bytes, offset);
    if word(28) != 0 {
        return Err(Error::UNSUPPORTED);
    }
    let typeless = DepthTextureFormat::from_dxgi(word(12));
    Ok(Descriptor::One(
        Texture1DDesc {
            width: word(0),
            mip_levels: word(4),
            array_size: word(8),
            format: match typeless {
                Some(depth) => depth.pixel_format(),
                None => format(word(12))?,
            },
            usage: texture_usage(decode_usage(word(16), word(24))?),
            bind: TextureBind(word(20)),
        },
        typeless.is_some(),
    ))
}

fn read_2d(host: &impl Host, address: u64) -> Result<Two> {
    let bytes = memory::read::<44>(host, address)?;
    let word = |offset| memory::at_u32(&bytes, offset);
    if word(40) & !(4 | 1) != 0 {
        return Err(Error::UNSUPPORTED);
    }
    let samples = word(20);
    let pattern = SamplePattern::from_quality(word(24)).ok_or(Error::INVALID_ARGUMENT)?;
    let typeless = DepthTextureFormat::from_dxgi(word(16));
    Ok(Two {
        desc: Texture2DDesc {
            width: word(0),
            height: word(4),
            mip_levels: word(8),
            format: match typeless {
                Some(depth) => depth.pixel_format(),
                None => format(word(16))?,
            },
            usage: texture_usage(decode_usage(word(28), word(36))?),
            bind: TextureBind(word(32)),
        },
        layers: word(12),
        samples,
        pattern,
        misc: word(40),
        typeless_depth: typeless.is_some(),
    })
}

fn read_3d(host: &impl Host, address: u64) -> Result<Texture3DDesc> {
    let bytes = memory::read::<36>(host, address)?;
    let word = |offset| memory::at_u32(&bytes, offset);
    if word(32) != 0 {
        return Err(Error::UNSUPPORTED);
    }
    Ok(Texture3DDesc {
        width: word(0),
        height: word(4),
        depth: word(8),
        mip_levels: word(12),
        format: format(word(16))?,
        usage: texture_usage(decode_usage(word(20), word(28))?),
        bind: TextureBind(word(24)),
    })
}

fn attachment(
    host: &impl Host,
    address: u64,
    format: PixelFormat,
    depth: bool,
    dimension: TextureDimension,
    typeless: bool,
) -> Result<(u32, u32, DepthReadOnly)> {
    let (flags, offset, bytes) = if depth {
        let bytes = memory::read::<24>(host, address)?;
        (memory::at_u32(&bytes, 8), 12, bytes)
    } else {
        let mut bytes = [0; 24];
        bytes[..20].copy_from_slice(&memory::read::<20>(host, address)?);
        (0, 8, bytes)
    };
    let word = |offset| memory::at_u32(&bytes, offset);
    let kind = word(4);
    if typeless
        && (word(0) != raw_format(format)?
            || !matches!(
                (kind, dimension),
                (1, TextureDimension::D1)
                    | (2, TextureDimension::D1Array)
                    | (3, TextureDimension::D2)
                    | (
                        4,
                        TextureDimension::D2Array
                            | TextureDimension::Cube
                            | TextureDimension::CubeArray
                    )
                    | (5, TextureDimension::D2Ms)
                    | (6, TextureDimension::D2MsArray)
            ))
    {
        return Err(Error::INVALID_ARGUMENT);
    }
    if dimension == TextureDimension::D2MsArray && kind != if depth { 6 } else { 7 } {
        return Err(Error::INVALID_ARGUMENT);
    }
    if word(0) != 0 && word(0) != raw_format(format)? {
        return Err(Error::UNSUPPORTED);
    }
    let flags = DepthReadOnly::from_bits(flags).ok_or(Error::INVALID_ARGUMENT)?;
    let (mip, layer) = match (depth, kind) {
        (true, 1 | 3) | (false, 2 | 4) => (word(offset), 0),
        (true, 2 | 4) | (false, 3 | 5) if word(offset + 8) == 1 => (word(offset), word(offset + 4)),
        (true, 5) | (false, 6) => (0, 0),
        (true, 6) | (false, 7) if word(offset + 4) == 1 => (0, word(offset)),
        _ => return Err(Error::UNSUPPORTED),
    };
    Ok((mip, layer, flags))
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
    fn read(host: &impl Host, address: u64) -> Result<Self> {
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
            10 => (
                TextureDimension::CubeArray,
                word(8),
                word(12),
                word(16),
                word(20).checked_mul(6).ok_or(Error::INVALID_ARGUMENT)?,
            ),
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

    fn require_format(&self, format: PixelFormat) -> Result<()> {
        if self.format == 0 || self.format == raw_format(format)? {
            Ok(())
        } else {
            Err(Error::UNSUPPORTED)
        }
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

fn raw_format(value: PixelFormat) -> Result<u32> {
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
    format: PixelFormat,
    dimension: TextureDimension,
) -> Result<(u32, u32, u32)> {
    let bytes = memory::read::<20>(host, address)?;
    let word = |offset| memory::at_u32(&bytes, offset);
    if word(0) != raw_format(format)? || word(4) != uav_dimension(dimension)? {
        return Err(Error::INVALID_ARGUMENT);
    }
    match dimension {
        TextureDimension::D1 | TextureDimension::D2 => Ok((word(8), 0, 1)),
        _ => Ok((word(8), word(12), word(16))),
    }
}
