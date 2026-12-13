use super::{
    Device, Error, Host, Interface, Object, Process, Result,
    memory::{self, Arguments},
    tile_layout::{self, coordinate, tile_region},
};
use crate::{
    direct3d11::{TextureResource, TileCommand, TileCopyDirection},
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
        tile_layout::publish(host, layout.as_ref(), args)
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
        let tile_layout::Update { regions, ranges } = tile_layout::update(host, &layout, args)?;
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
