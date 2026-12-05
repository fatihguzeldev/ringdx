use super::{
    Device, Error, Host, Interface, Object, Process, Result, Value, Write,
    mapping::{Key, Native},
    memory::{self, Arguments},
};
use crate::{
    direct3d11::TextureBox,
    graphics::{PixelFormat, Rect},
};

struct Rows {
    mapped: [usize; 3],
    guest: [usize; 3],
    dimensions: [usize; 2],
    row_bytes: usize,
}

impl Rows {
    fn region(&self, layout: [usize; 3], slice: usize, row: usize) -> std::ops::Range<usize> {
        let [offset, row_pitch, slice_pitch] = layout;
        let start = offset + slice * slice_pitch + row * row_pitch;
        start..start + self.row_bytes
    }

    fn end(&self, layout: [usize; 3]) -> Result<usize> {
        let [offset, row_pitch, slice_pitch] = layout;
        let [rows, slices] = self.dimensions;
        offset_for(offset, [(slices - 1, slice_pitch), (rows - 1, row_pitch)])?
            .checked_add(self.row_bytes)
            .ok_or(Error::INVALID_ARGUMENT)
    }

    fn positions(&self) -> impl Iterator<Item = (usize, usize)> {
        let [rows, slices] = self.dimensions;
        (0..slices).flat_map(move |slice| (0..rows).map(move |row| (slice, row)))
    }
}

impl Process {
    pub(super) fn transfer_mapped_subresource(
        &mut self,
        host: &mut impl Host,
        device: &Device,
        write: bool,
        args: Arguments<'_>,
    ) -> Result<u64> {
        args.count(6)?;
        let (object_address, subresource, area, data, pitches) = if write {
            (
                args[0],
                args.u32(1),
                args[2],
                args[3],
                [args.u32(4), args.u32(5)],
            )
        } else {
            (
                args[3],
                args.u32(4),
                args[5],
                args[0],
                [args.u32(1), args.u32(2)],
            )
        };
        device.dxgi_device().check_live()?;
        let reference = host.interface(object_address)?;
        if !reference.interface.derives(Interface::Resource) {
            return Err(Error::INVALID_ARGUMENT);
        }
        let (format, dimensions, owner) = match self.object(reference)? {
            Object::Texture2D(texture) => {
                let desc = texture.desc();
                let mip = subresource % desc.mip_levels;
                (
                    desc.format,
                    [(desc.width >> mip).max(1), (desc.height >> mip).max(1), 1],
                    texture.device(),
                )
            }
            Object::Texture3D(texture) => {
                let desc = texture.desc();
                if subresource >= desc.mip_levels {
                    return Err(Error::INVALID_ARGUMENT);
                }
                let extent =
                    [desc.width, desc.height, desc.depth].map(|size| (size >> subresource).max(1));
                (desc.format, extent, texture.device())
            }
            _ => return Err(Error::INVALID_ARGUMENT),
        };
        if !device.same_object(&owner) {
            return Err(Error::INVALID_ARGUMENT);
        }
        let (identity, _) = Object::Immediate(device.immediate_context()).identity();
        let context = self
            .identities
            .get(&identity)
            .ok_or(Error::INVALID_CALL)?
            .id;
        let mapping = self
            .mappings
            .get_mut(&Key {
                context,
                resource: reference.id,
                subresource,
            })
            .filter(|entry| entry.address == 0)
            .ok_or(Error::INVALID_CALL)?;
        let area = read_box(host, area, dimensions)?;
        if area.rect.left >= area.rect.right
            || area.rect.top >= area.rect.bottom
            || area.front >= area.back
        {
            return Ok(0);
        }
        let rows = transfer_rows(format, dimensions, area, mapping.native.pitches(), pitches)?;
        let [mapped_length, guest_length] = [true, false].map(|mapped| -> Result<usize> {
            rows.iter().flatten().try_fold(0usize, |size, copy| {
                Ok(size.max(copy.end(if mapped { copy.mapped } else { copy.guest })?))
            })
        });
        let (mapped_length, guest_length) = (mapped_length?, guest_length?);
        if write {
            let dst = match &mut mapping.native {
                Native::Texture(map, _) => map.bytes_mut(),
                Native::Volume(map) => map.bytes_mut(),
                _ => None,
            }
            .ok_or(Error::INVALID_CALL)?;
            if mapped_length > dst.len() {
                return Err(Error::INVALID_ARGUMENT);
            }
            let src = memory::read_vec(host, data, guest_length)?;
            for copy in rows.iter().flatten() {
                for (slice, row) in copy.positions() {
                    dst[copy.region(copy.mapped, slice, row)]
                        .copy_from_slice(&src[copy.region(copy.guest, slice, row)]);
                }
            }
        } else {
            let src = match &mapping.native {
                Native::Texture(map, _) => map.bytes(),
                Native::Volume(map) => map.bytes(),
                _ => None,
            }
            .ok_or(Error::INVALID_CALL)?;
            if mapped_length > src.len() {
                return Err(Error::INVALID_ARGUMENT);
            }
            memory::span(host, data, guest_length)?;
            let mut writes = Vec::new();
            let count = rows
                .iter()
                .flatten()
                .map(|copy| copy.dimensions[0] * copy.dimensions[1])
                .sum();
            writes
                .try_reserve_exact(count)
                .map_err(|_| Error::OUT_OF_MEMORY)?;
            for copy in rows.iter().flatten() {
                for (slice, row) in copy.positions() {
                    let address = data + copy.region(copy.guest, slice, row).start as u64;
                    writes.push(Write {
                        address,
                        value: Value::Bytes(&src[copy.region(copy.mapped, slice, row)]),
                    });
                }
            }
            host.publish(&writes)?;
        }
        Ok(0)
    }
}

fn read_box(
    host: &impl Host,
    pointer: u64,
    [width, height, depth]: [u32; 3],
) -> Result<TextureBox> {
    let [left, top, front, right, bottom, back] = if pointer == 0 {
        [0, 0, 0, width, height, depth]
    } else {
        let data = memory::read::<24>(host, pointer)?;
        std::array::from_fn(|i| memory::at_u32(&data, i * 4))
    };
    if right > width || bottom > height || back > depth {
        return Err(Error::INVALID_ARGUMENT);
    }
    Ok(TextureBox {
        rect: Rect {
            left,
            top,
            right,
            bottom,
        },
        front,
        back,
    })
}

fn offset_for(offset: usize, strides: [(usize, usize); 2]) -> Result<usize> {
    strides
        .into_iter()
        .try_fold(offset, |base, (index, stride)| {
            index
                .checked_mul(stride)
                .and_then(|stride| base.checked_add(stride))
                .ok_or(Error::INVALID_ARGUMENT)
        })
}

fn transfer_rows(
    format: PixelFormat,
    dimensions: [u32; 3],
    area: TextureBox,
    mapped: [u32; 2],
    guest: [u32; 2],
) -> Result<[Option<Rows>; 2]> {
    let [width, height, _] = dimensions;
    let rect = area.rect;
    let mut transfers = [None, None];
    if let PixelFormat::Video(video) = format {
        if video
            .data_size(rect.right - rect.left, rect.bottom - rect.top, guest[0])
            .is_none()
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        for (index, slot) in transfers.iter_mut().enumerate().take(video.plane_count()) {
            let plane = video.plane(index).unwrap();
            let region = plane.rectangle(rect).ok_or(Error::INVALID_ARGUMENT)?;
            let physical = video
                .plane_data(index, height, mapped[0])
                .ok_or(Error::INVALID_ARGUMENT)?;
            let linear = video
                .plane_data(index, rect.bottom - rect.top, guest[0])
                .ok_or(Error::INVALID_ARGUMENT)?;
            let column = plane
                .format
                .row_bytes(region.left)
                .ok_or(Error::INVALID_ARGUMENT)?;
            let row_bytes = plane
                .format
                .row_bytes(region.right - region.left)
                .ok_or(Error::INVALID_ARGUMENT)?;
            let offset = offset_for(
                physical.offset as usize,
                [
                    (region.top as usize, physical.pitch as usize),
                    (1, column as usize),
                ],
            )?;
            *slot = Some(Rows {
                mapped: [offset, physical.pitch as usize, 0],
                guest: [linear.offset as usize, linear.pitch as usize, 0],
                dimensions: [(region.bottom - region.top) as usize, 1],
                row_bytes: row_bytes as usize,
            });
        }
        return Ok(transfers);
    }
    let block = format.block_extent();
    if !rect.left.is_multiple_of(block)
        || !rect.top.is_multiple_of(block)
        || rect.right != width && !rect.right.is_multiple_of(block)
        || rect.bottom != height && !rect.bottom.is_multiple_of(block)
    {
        return Err(Error::INVALID_ARGUMENT);
    }
    let row_bytes = format
        .row_bytes(rect.right - rect.left)
        .ok_or(Error::INVALID_ARGUMENT)?;
    let rows = format.rows(rect.bottom - rect.top);
    let slices = area.back - area.front;
    let min_slice = guest[0]
        .checked_mul(rows - 1)
        .and_then(|offset| offset.checked_add(row_bytes))
        .ok_or(Error::INVALID_ARGUMENT)?;
    if guest[0] < row_bytes || slices > 1 && guest[1] < min_slice {
        return Err(Error::INVALID_ARGUMENT);
    }
    let x = format.row_bytes(rect.left).ok_or(Error::INVALID_ARGUMENT)? as usize;
    let offset = offset_for(
        x,
        [
            (area.front as usize, mapped[1] as usize),
            ((rect.top / block) as usize, mapped[0] as usize),
        ],
    )?;
    transfers[0] = Some(Rows {
        mapped: [offset, mapped[0] as usize, mapped[1] as usize],
        guest: [0, guest[0] as usize, guest[1] as usize],
        dimensions: [rows as usize, slices as usize],
        row_bytes: row_bytes as usize,
    });
    Ok(transfers)
}
