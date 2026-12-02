use super::{
    DeviceMethod, Error, Host, Interface, Object, Process, Result,
    invoke::{decode_usage, encode_usage},
    memory::{self, Arguments},
};
use crate::{
    direct3d11::{
        BufferUsage, Device, Texture1DDesc, Texture2DDesc, Texture3DDesc, TextureBind, TextureData,
        TextureResource, TextureUsage, VolumeData, queries,
    },
    graphics::{PixelFormat, modern::TextureDimension},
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
            DeviceMethod::CreateTexture1D => Descriptor::One(read_1d(host, args[0])?),
            DeviceMethod::CreateTexture2D => Descriptor::Two(read_2d(host, args[0])?),
            DeviceMethod::CreateTexture3D => Descriptor::Three(read_3d(host, args[0])?),
            _ => unreachable!(),
        };
        let initial = descriptor.initial_data(host, args[1])?;
        let texture = match descriptor {
            Descriptor::One(desc) => Object::Texture2D(
                device.create_texture_1d(desc, initial.as_ref().map(rows).as_deref())?,
            ),
            Descriptor::Two(Two {
                desc,
                layers,
                samples,
                misc,
            }) => {
                let rows = initial.as_ref().map(rows);
                let initial = rows.as_deref();
                let texture = match (samples, layers, misc & 4 != 0) {
                    (1, 1, false) => device.create_texture_2d(desc, initial)?,
                    (1, 6, true) => device.create_texture_cube(desc, initial)?,
                    (1, layers, true) if layers.is_multiple_of(6) => {
                        device.create_cube_texture_array(desc, layers / 6, initial)?
                    }
                    (1, layers, false) => device.create_texture_2d_array(desc, layers, initial)?,
                    (samples, 1, false) if initial.is_none() => {
                        device.create_multisampled_texture_2d(desc, samples)?
                    }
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
        if args[2] == 0 {
            return Ok(1);
        }
        let interface = texture.primary();
        self.output(host, args[2], texture, interface)?;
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
                let (mip, layer) = if desc == 0 {
                    (0, 0)
                } else {
                    attachment(host, desc, resource.format(), false)?
                };
                Object::RenderTarget(
                    device.create_render_target_view_at_layer(&resource, mip, layer)?,
                )
            }
            (DeviceMethod::CreateDepthStencilView, Object::Texture2D(resource)) => {
                let (mip, layer) = if desc == 0 {
                    (0, 0)
                } else {
                    attachment(host, desc, resource.format(), true)?
                };
                if layer != 0 {
                    return Err(Error::UNSUPPORTED);
                }
                Object::DepthStencil(device.create_depth_stencil_view(&resource, mip)?)
            }
            (DeviceMethod::CreateShaderResourceView, Object::Texture2D(resource)) => {
                if desc == 0 {
                    Object::TextureSrv(device.create_shader_resource_view(
                        &resource,
                        0,
                        u32::MAX,
                    )?)
                } else {
                    let view = Srv::read(host, desc, resource.format())?;
                    Object::TextureSrv(device.create_shader_resource_view_at_layers(
                        &resource,
                        view.dim,
                        view.mip,
                        view.mips,
                        view.layer,
                        view.layers,
                    )?)
                }
            }
            (DeviceMethod::CreateShaderResourceView, Object::Texture3D(resource)) => {
                let (mip, mips) = if desc == 0 {
                    (0, u32::MAX)
                } else {
                    let view = Srv::read(host, desc, resource.desc().format)?;
                    if view.dim != TextureDimension::D3 {
                        return Err(Error::INVALID_ARGUMENT);
                    }
                    (view.mip, view.mips)
                };
                Object::TextureSrv(device.create_volume_shader_resource_view(&resource, mip, mips)?)
            }
            _ => return Err(Error::UNSUPPORTED),
        };
        if args[2] == 0 {
            return Ok(1);
        }
        let interface = object.primary();
        self.output(host, args[2], object, interface)?;
        Ok(0)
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
                let format = raw_format(desc.format)?;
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
                        0,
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
            (Object::DepthStencil(view), 7) => {
                self.texture_resource(host, args, Object::Texture2D(view.resource()))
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

    pub(super) fn set_render_targets(
        &self,
        host: &impl Host,
        context: &Object,
        args: Arguments<'_>,
    ) -> Result<u64> {
        args.count(3)?;
        let count = args.u32(0);
        if count > 8 {
            return Err(Error::INVALID_ARGUMENT);
        }
        let mut render_targets = Vec::with_capacity(count as usize);
        for index in 0..u64::from(count) {
            let slot = args[1]
                .checked_add(index * memory::pointer_bytes(host) as u64)
                .ok_or(super::POINTER)?;
            let address = memory::pointer(host, slot)?;
            let target = if address != 0 {
                let Object::RenderTarget(target) =
                    self.get(host, address, Interface::RenderTargetView)?
                else {
                    return Err(Error::INVALID_ARGUMENT);
                };
                Some(target)
            } else {
                None
            };
            render_targets.push(target);
        }
        let depth_stencil = if args[2] != 0 {
            let Object::DepthStencil(depth) =
                self.get(host, args[2], Interface::DepthStencilView)?
            else {
                return Err(Error::INVALID_ARGUMENT);
            };
            Some(depth)
        } else {
            None
        };
        let targets = render_targets
            .iter()
            .map(Option::as_ref)
            .collect::<Vec<_>>();
        match context {
            Object::Immediate(ctx) => {
                ctx.set_render_target_slots(&targets, depth_stencil.as_ref())?
            }
            Object::Deferred(ctx) => ctx
                .borrow_mut()
                .set_render_target_slots(&targets, depth_stencil.as_ref())?,
            _ => unreachable!(),
        }
        Ok(0)
    }

    pub(super) fn get_render_targets(
        &mut self,
        host: &mut impl Host,
        context: &Object,
        args: Arguments<'_>,
    ) -> Result<u64> {
        args.count(3)?;
        let count = args.u32(0);
        if count > 8 {
            return Err(Error::INVALID_ARGUMENT);
        }
        let pointer = memory::pointer_bytes(host);
        if args[1] != 0 && count != 0 {
            memory::span(host, args[1], count as usize * pointer)?;
        }
        if args[2] != 0 {
            memory::span(host, args[2], pointer)?;
        }
        let ctx = match context {
            Object::Immediate(ctx) => ctx.clone(),
            Object::Deferred(ctx) => ctx.borrow().state_context().clone(),
            _ => unreachable!(),
        };
        let (targets, depth) = ctx.render_target_slots();
        let mut objects = Vec::with_capacity(9);
        if args[1] != 0 {
            for index in 0..count {
                objects.push((
                    args[1] + u64::from(index) * pointer as u64,
                    targets[index as usize].clone().map(Object::RenderTarget),
                    Interface::RenderTargetView,
                ));
            }
        }
        if args[2] != 0 {
            objects.push((
                args[2],
                depth.map(Object::DepthStencil),
                Interface::DepthStencilView,
            ));
        }
        self.output_array(host, objects)
    }
}

#[derive(Clone, Copy)]
struct Two {
    desc: Texture2DDesc,
    layers: u32,
    samples: u32,
    misc: u32,
}

enum Descriptor {
    One(Texture1DDesc),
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
            Self::One(desc) => (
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
            let row_pitch = if matches!(self, Self::One(_)) {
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

fn read_1d(host: &impl Host, address: u64) -> Result<Texture1DDesc> {
    let bytes = memory::read::<32>(host, address)?;
    let word = |offset| memory::at_u32(&bytes, offset);
    if word(28) != 0 {
        return Err(Error::UNSUPPORTED);
    }
    Ok(Texture1DDesc {
        width: word(0),
        mip_levels: word(4),
        array_size: word(8),
        format: format(word(12))?,
        usage: texture_usage(decode_usage(word(16), word(24))?),
        bind: TextureBind(word(20)),
    })
}

fn read_2d(host: &impl Host, address: u64) -> Result<Two> {
    let bytes = memory::read::<44>(host, address)?;
    let word = |offset| memory::at_u32(&bytes, offset);
    if word(24) != 0 || word(40) & !(4 | 1) != 0 {
        return Err(Error::UNSUPPORTED);
    }
    Ok(Two {
        desc: Texture2DDesc {
            width: word(0),
            height: word(4),
            mip_levels: word(8),
            format: format(word(16))?,
            usage: texture_usage(decode_usage(word(28), word(36))?),
            bind: TextureBind(word(32)),
        },
        layers: word(12),
        samples: word(20),
        misc: word(40),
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
) -> Result<(u32, u32)> {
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
    if flags != 0 || word(0) != 0 && word(0) != raw_format(format)? {
        return Err(Error::UNSUPPORTED);
    }
    Ok(match (depth, kind) {
        (true, 1 | 3) | (false, 2 | 4) => (word(offset), 0),
        (true, 2 | 4) | (false, 3 | 5) if word(offset + 8) == 1 => (word(offset), word(offset + 4)),
        (true, 5) | (false, 6) => (0, 0),
        (true, 6) | (false, 7) if word(offset + 4) == 1 => (0, word(offset)),
        _ => return Err(Error::UNSUPPORTED),
    })
}

struct Srv {
    dim: TextureDimension,
    mip: u32,
    mips: u32,
    layer: u32,
    layers: u32,
}

impl Srv {
    fn read(host: &impl Host, address: u64, format: PixelFormat) -> Result<Self> {
        let bytes = memory::read::<24>(host, address)?;
        let word = |offset| memory::at_u32(&bytes, offset);
        if word(0) != 0 && word(0) != raw_format(format)? {
            return Err(Error::UNSUPPORTED);
        }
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
            dim,
            mip,
            mips,
            layer,
            layers,
        })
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
