use super::{
    Device, Error, Host, Interface, Object, Process, Result, Value, Write,
    memory::{self, Arguments},
};
use crate::{
    direct3d11::{
        TextureResource, TileCommand, TileCoordinate, TileCopyDirection, TileRange, TileRangeKind,
        TileRegion,
    },
    graphics::{Renderer, tiled::TILE_BYTES},
};
use std::rc::Rc;

pub(super) const TILE_POOL: u32 = 0x20000;
pub(super) const TILED: u32 = 0x40000;

impl Process {
    pub(super) fn resource_tiling(
        &mut self,
        host: &mut impl Host,
        device: &Device,
        args: Arguments<'_>,
    ) -> Result<u64> {
        args.count(7)?;
        let resource = self.tile_resource(host, args[0], false)?;
        let layout = device.resource_tiling(&resource)?;
        let mut packed = [0; 12];
        let mut shape = [0; 12];
        let mut rows = Vec::new();
        let mut count = 0u32;
        let total = if let Some(layout) = layout {
            let mips = layout.packed_mips();
            packed[0] = mips.standard_mips as u8;
            packed[1] = mips.packed_mips as u8;
            packed[4..8].copy_from_slice(&mips.tiles_per_slice.to_le_bytes());
            packed[8..].copy_from_slice(&mips.first_tile.to_le_bytes());
            for (word, size) in shape.chunks_exact_mut(4).zip(layout.tile_shape()) {
                word.copy_from_slice(&size.to_le_bytes());
            }
            if args[4] != 0 {
                let requested = u32::from_le_bytes(memory::read(host, args[4])?);
                let start = args.u32(5);
                count = requested.min(layout.subresource_count().saturating_sub(start));
                let bytes = array_bytes(count, 12)?;
                if bytes != 0 {
                    memory::validate_output(host, args[6], bytes)?;
                    rows.try_reserve_exact(bytes)
                        .map_err(|_| Error::OUT_OF_MEMORY)?;
                    for subresource in start..start + count {
                        let info = layout
                            .subresource_tiling(subresource)
                            .ok_or(Error::INVALID_ARGUMENT)?;
                        rows.extend_from_slice(&info.size[0].to_le_bytes());
                        rows.extend_from_slice(
                            &u16::try_from(info.size[1])
                                .map_err(|_| Error::INVALID_ARGUMENT)?
                                .to_le_bytes(),
                        );
                        rows.extend_from_slice(
                            &u16::try_from(info.size[2])
                                .map_err(|_| Error::INVALID_ARGUMENT)?
                                .to_le_bytes(),
                        );
                        rows.extend_from_slice(&info.first_tile.to_le_bytes());
                    }
                }
            }
            layout.total_tiles()
        } else {
            0
        };
        let total = total.to_le_bytes();
        let count = count.to_le_bytes();
        let mut writes = [const {
            Write {
                address: 0,
                value: Value::Bytes(&[]),
            }
        }; 5];
        let mut used = 0;
        for (address, bytes) in [
            (args[1], total.as_slice()),
            (args[2], packed.as_slice()),
            (args[3], shape.as_slice()),
            (args[4], count.as_slice()),
            (args[6], rows.as_slice()),
        ] {
            if address != 0 && !bytes.is_empty() {
                writes[used] = Write {
                    address,
                    value: Value::Bytes(bytes),
                };
                used += 1;
            }
        }
        self.publish(host, &writes[..used])?;
        Ok(0)
    }

    pub(super) fn tile_call(
        &self,
        host: &impl Host,
        renderer: &mut impl Renderer,
        context: Object,
        slot: u32,
        args: Arguments<'_>,
    ) -> Result<u64> {
        let device = super::bindings::immediate_view(&context).device();
        let command = match slot {
            134 => self.tile_mapping_args(host, &device, args)?,
            135 => {
                args.count(6)?;
                TileCommand::CopyMappings {
                    destination: self.tile_resource(host, args[0], false)?,
                    destination_start: coordinate(memory::read(host, args[1])?),
                    source: self.tile_resource(host, args[2], false)?,
                    source_start: coordinate(memory::read(host, args[3])?),
                    region: tile_region(memory::read(host, args[4])?),
                    no_overwrite: no_overwrite(args.u32(5))?,
                }
            }
            136 => {
                args.count(6)?;
                let flags = args.u32(5);
                let direction = match flags & !1 {
                    2 => TileCopyDirection::BufferToTiles,
                    4 => TileCopyDirection::TilesToBuffer,
                    _ => return Err(Error::INVALID_ARGUMENT),
                };
                TileCommand::CopyTiles {
                    resource: self.tile_resource(host, args[0], false)?,
                    start: coordinate(memory::read(host, args[1])?),
                    region: tile_region(memory::read(host, args[2])?),
                    buffer: self.buffer(host, args[3])?.ok_or(Error::INVALID_ARGUMENT)?,
                    buffer_offset: args[4],
                    direction,
                    no_overwrite: flags & 1 != 0,
                }
            }
            137 => {
                args.count(5)?;
                let no_overwrite = no_overwrite(args.u32(4))?;
                let resource = self.tile_resource(host, args[0], false)?;
                let start = coordinate(memory::read(host, args[1])?);
                let region = tile_region(memory::read(host, args[2])?);
                let layout = device
                    .resource_tiling(&resource)?
                    .ok_or(Error::INVALID_ARGUMENT)?;
                let count = layout
                    .region(start, region, false)
                    .ok_or(Error::INVALID_ARGUMENT)?
                    .len();
                let length = count
                    .checked_mul(TILE_BYTES as usize)
                    .ok_or(Error::INVALID_ARGUMENT)?;
                let data = Rc::from(memory::read_vec(host, args[3], length)?);
                TileCommand::UpdateTiles {
                    resource,
                    start,
                    region,
                    data,
                    no_overwrite,
                }
            }
            138 => {
                args.count(2)?;
                TileCommand::ResizePool {
                    pool: self.buffer(host, args[0])?.ok_or(Error::INVALID_ARGUMENT)?,
                    bytes: args[1],
                }
            }
            139 => {
                args.count(2)?;
                let target = |address| {
                    if address == 0 {
                        Ok(None)
                    } else {
                        self.tile_resource(host, address, true).map(Some)
                    }
                };
                TileCommand::Barrier {
                    before: target(args[0])?,
                    after: target(args[1])?,
                }
            }
            _ => unreachable!(),
        };
        match context {
            Object::Immediate(context) => context.execute_tile_command(renderer, &command)?,
            Object::Deferred(context) => context.borrow_mut().record_tile_command(command)?,
            _ => unreachable!(),
        }
        Ok(0)
    }

    fn tile_mapping_args(
        &self,
        host: &impl Host,
        device: &Device,
        args: Arguments<'_>,
    ) -> Result<TileCommand> {
        args.count(10)?;
        let no_overwrite = no_overwrite(args.u32(9))?;
        let resource = self.tile_resource(host, args[0], false)?;
        let layout = device
            .resource_tiling(&resource)?
            .ok_or(Error::INVALID_ARGUMENT)?;
        let pool = self.buffer(host, args[4])?;
        let (region_count, range_count) = (args.u32(1), args.u32(5));
        if region_count == 0 || range_count == 0 || region_count != 1 && args[2] == 0 {
            return Err(Error::INVALID_ARGUMENT);
        }
        let count_bytes = array_bytes(region_count, 16)?;
        let coords = optional_array(host, args[2], count_bytes)?;
        let shapes = optional_array(host, args[3], count_bytes)?;
        let default_region = TileRegion {
            tiles: if coords.is_some() {
                1
            } else {
                layout.total_tiles()
            },
            box_size: None,
        };
        let mut regions = Vec::new();
        regions
            .try_reserve_exact(region_count as usize)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        let mut tiles = 0u32;
        for index in 0..region_count as usize {
            let start = coords.as_ref().map_or_else(
                || coordinate([0; 16]),
                |bytes| coordinate(bytes[index * 16..index * 16 + 16].try_into().unwrap()),
            );
            let region = shapes.as_ref().map_or(default_region, |bytes| {
                tile_region(bytes[index * 16..index * 16 + 16].try_into().unwrap())
            });
            let count = layout
                .region(start, region, true)
                .ok_or(Error::INVALID_ARGUMENT)?
                .len();
            tiles = tiles
                .checked_add(u32::try_from(count).map_err(|_| Error::INVALID_ARGUMENT)?)
                .ok_or(Error::INVALID_ARGUMENT)?;
            regions.push((start, region));
        }
        let count_bytes = array_bytes(range_count, 4)?;
        let flags = optional_array(host, args[6], count_bytes)?;
        let lengths = optional_array(host, args[8], count_bytes)?;
        let default_length = if range_count == 1 { tiles } else { 1 };
        let mut ranges = Vec::new();
        ranges
            .try_reserve_exact(range_count as usize)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        for index in 0..range_count as usize {
            let flag = flags
                .as_ref()
                .map_or(0, |bytes| memory::at_u32(bytes, index * 4));
            let kind = match flag {
                0 | 4 => {
                    memory::span(host, args[7], count_bytes)?;
                    let address = args[7] + index as u64 * 4;
                    let tile = u32::from_le_bytes(memory::read(host, address)?);
                    if flag == 0 {
                        TileRangeKind::Sequential { first_tile: tile }
                    } else {
                        TileRangeKind::Reuse { tile }
                    }
                }
                1 => TileRangeKind::Null,
                2 => TileRangeKind::Skip,
                _ => return Err(Error::INVALID_ARGUMENT),
            };
            let count = lengths
                .as_ref()
                .map_or(default_length, |bytes| memory::at_u32(bytes, index * 4));
            ranges.push(TileRange { kind, count });
        }
        Ok(TileCommand::UpdateMappings {
            resource,
            pool,
            regions,
            ranges,
            no_overwrite,
        })
    }

    fn tile_resource(
        &self,
        host: &impl Host,
        address: u64,
        view_allowed: bool,
    ) -> Result<TextureResource> {
        let interface = if view_allowed {
            Interface::DeviceChild
        } else {
            Interface::Resource
        };
        Ok(match self.get(host, address, interface)? {
            Object::Buffer(buffer) => TextureResource::Buffer(buffer),
            Object::Texture2D(texture) if !texture.is_one_dimensional() => {
                TextureResource::Texture2D(texture)
            }
            Object::Texture3D(texture) => TextureResource::Texture3D(texture),
            Object::TextureSrv(view) if view_allowed => view.resource(),
            Object::RenderTarget(view) if view_allowed => view.resource(),
            Object::DepthStencil(view) if view_allowed => {
                TextureResource::Texture2D(view.resource())
            }
            Object::TextureUav(view) if view_allowed => view.resource(),
            Object::BufferSrv(view) if view_allowed => TextureResource::Buffer(view.resource()),
            Object::BufferUav(view) if view_allowed => TextureResource::Buffer(view.resource()),
            _ => return Err(Error::INVALID_ARGUMENT),
        })
    }
}

fn no_overwrite(flags: u32) -> Result<bool> {
    if flags & !1 != 0 {
        return Err(Error::INVALID_ARGUMENT);
    }
    Ok(flags != 0)
}

fn array_bytes(count: u32, stride: usize) -> Result<usize> {
    (count as usize)
        .checked_mul(stride)
        .ok_or(Error::INVALID_ARGUMENT)
}

fn optional_array(host: &impl Host, address: u64, len: usize) -> Result<Option<Vec<u8>>> {
    if address == 0 {
        Ok(None)
    } else {
        memory::read_vec(host, address, len).map(Some)
    }
}

fn coordinate(bytes: [u8; 16]) -> TileCoordinate {
    TileCoordinate {
        x: memory::at_u32(&bytes, 0),
        y: memory::at_u32(&bytes, 4),
        z: memory::at_u32(&bytes, 8),
        subresource: memory::at_u32(&bytes, 12),
    }
}

fn tile_region(bytes: [u8; 16]) -> TileRegion {
    let dimensions = memory::at_u32(&bytes, 12);
    TileRegion {
        tiles: memory::at_u32(&bytes, 0),
        box_size: (memory::at_u32(&bytes, 4) != 0).then(|| {
            [
                memory::at_u32(&bytes, 8),
                dimensions & 0xffff,
                dimensions >> 16,
            ]
        }),
    }
}
