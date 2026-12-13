use super::super::tile_layout::{self, coordinate, tile_region};
use super::*;
use api::Reserved;

impl Object {
    pub(super) fn tile_resource(&self) -> Result<Reserved<'_>> {
        match self {
            Self::Buffer(b) => Ok(Reserved::Buffer(b)),
            Self::Texture(t) => Ok(Reserved::Texture(t)),
            _ => Err(Error::INVALID_ARGUMENT),
        }
    }
}

impl Process {
    pub(super) fn create_reserved12(
        &mut self,
        host: &mut impl Host,
        device: &api::Device,
        a: Arguments<'_>,
        creation: resource::Creation,
    ) -> Result<u64> {
        if !Interface::Resource12_2.derives(memory::iid(host, a[3])?) {
            return Err(NO_INTERFACE);
        }
        if a[4] != 0 {
            memory::validate_output(host, a[4], memory::pointer_bytes(host))?;
        }
        let desc = memory::read::<56>(host, a[0])?;
        let at = |i| memory::at_u32(&desc, i);
        if at(12) != 0
            || at(20) != 0
            || !matches!((at(8), at(36)), (0, _) | (65536, 1) | (4194304, 2..))
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let initial = creation.state(a.u32(1), api::HeapType::Default);
        let layout = resource::layout(&desc);
        device.validate_reserved_resource(layout, at(48), at(36))?;
        let object = match at(0) {
            1 if heap::buffer(&desc) && a[2] == 0 => {
                Object::Buffer(device.reserved_buffer_with_flags(at(16), initial, at(48))?)
            }
            3 | 4 if at(44) == 2 => {
                resource::validate_clear(host, &desc, a[2])?;
                Object::Texture(device.create_reserved_texture(
                    layout,
                    resource::sampling(&desc)?,
                    at(48),
                    initial,
                )?)
            }
            3 | 4 if at(44) == 3 => return Err(Error::UNSUPPORTED),
            _ => return Err(Error::INVALID_ARGUMENT),
        };
        creation.initialize(a.u32(1), &object)?;
        self.publish12(host, a[3], a[4], object)
    }

    pub(super) fn tiling12(
        &self,
        host: &mut impl Host,
        device: &api::Device,
        a: Arguments<'_>,
    ) -> Result<u64> {
        let resource = self.explicit_object(host, a[0], Interface::Resource12)?;
        if !resource.parent(&self.explicit.devices)?.same_object(device) {
            return Err(Error::INVALID_ARGUMENT);
        }
        let layout = resource.tile_resource()?.layout().ok();
        tile_layout::publish(host, layout, a)
    }

    pub(super) fn tile_mappings12(
        &self,
        host: &impl Host,
        queue: &api::CommandQueue,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<()> {
        let dst = self.explicit_object(host, a[0], Interface::Resource12)?;
        let dst = dst.tile_resource()?;
        if slot == 8 {
            if a.u32(9) & !1 != 0 {
                return Err(Error::INVALID_ARGUMENT);
            }
            let heap = if a[4] == 0 {
                None
            } else {
                let Object::Heap(heap) = self.explicit_object(host, a[4], Interface::Heap12)?
                else {
                    return Err(Error::INVALID_ARGUMENT);
                };
                Some(heap)
            };
            let update = tile_layout::update(host, dst.layout()?, a)?;
            queue.update_tile_mappings(
                dst,
                &update.regions,
                heap.as_ref().map(|heap| heap.value.tiles()),
                update.ranges,
            )?;
        } else {
            if a.u32(5) & !1 != 0 {
                return Err(Error::INVALID_ARGUMENT);
            }
            let src = self.explicit_object(host, a[2], Interface::Resource12)?;
            queue.copy_tile_mappings(
                dst,
                coordinate(memory::read(host, a[1])?),
                src.tile_resource()?,
                coordinate(memory::read(host, a[3])?),
                tile_region(memory::read(host, a[4])?),
            )?;
        }
        Ok(())
    }

    pub(super) fn copy_tiles12(
        &self,
        host: &impl Host,
        list: &mut api::CommandList,
        a: Arguments<'_>,
    ) -> Result<()> {
        let dst = self.explicit_object(host, a[0], Interface::Resource12)?;
        let Object::Buffer(linear) = self.explicit_object(host, a[3], Interface::Resource12)?
        else {
            return Err(Error::INVALID_ARGUMENT);
        };
        let to_tiles = match a.u32(5) & !1 {
            2 => true,
            4 => false,
            _ => return Err(Error::INVALID_ARGUMENT),
        };
        list.copy_tiles(
            dst.tile_resource()?,
            coordinate(memory::read(host, a[1])?),
            tile_region(memory::read(host, a[2])?),
            &linear,
            a[4],
            to_tiles,
        );
        Ok(())
    }
}
