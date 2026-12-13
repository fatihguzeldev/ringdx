//! Copy caller-owned columns before a batch edit. A strided column can span
//! more bytes than guest memory, even with only two entries.
use super::*;
use d2::sprites::{Column, SpriteBatch, SpriteColumns};

fn read_column(
    host: &impl Host,
    base: u64,
    count: u32,
    stride: u32,
    size: usize,
) -> Result<Vec<u8>> {
    if base == 0 || count == 0 {
        return Ok(Vec::new());
    }
    if stride == 0 {
        return memory::read_vec(host, base, size);
    }
    let count = count as usize;
    let step = stride as usize;
    let len = (count - 1)
        .checked_mul(step)
        .and_then(|v| v.checked_add(size))
        .ok_or(POINTER)?;
    if step == size {
        return memory::read_vec(host, base, len);
    }
    memory::span(host, base, len)?;
    let last = base + (len - size) as u64;
    host.validate_read(last, size)?;
    let packed = count.checked_mul(size).ok_or(Error::OUT_OF_MEMORY)?;
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(packed)
        .map_err(|_| Error::OUT_OF_MEMORY)?;
    bytes.resize(packed, 0);
    for (i, slot) in bytes.chunks_exact_mut(size).enumerate() {
        host.read(base + (i * step) as u64, slot)?;
    }
    Ok(bytes)
}

fn column<T>(bytes: &[u8], stride: u32) -> Option<Column<'_, T>> {
    (!bytes.is_empty()).then_some(Column::Strided {
        bytes,
        stride: if stride == 0 {
            0
        } else {
            size_of::<T>() as u32
        },
    })
}

pub(super) fn call(
    host: &mut impl Host,
    batch: &SpriteBatch,
    slot: u32,
    a: Arguments<'_>,
) -> Result<u64> {
    match slot {
        4 | 5 => {
            let i = usize::from(slot == 5);
            let count = a.u32(i);
            if count as usize > d2::sprites::MAX_SPRITES {
                return Err(Error::OUT_OF_MEMORY);
            }
            let input = |index: usize, size| {
                read_column(host, a[i + 1 + index], count, a.u32(i + 5 + index), size)
            };
            let destinations = input(0, 16)?;
            let sources = input(1, 16)?;
            let colors = input(2, 16)?;
            let transforms = input(3, 24)?;
            let columns = SpriteColumns {
                destinations: column(&destinations, a.u32(i + 5)),
                sources: column(&sources, a.u32(i + 6)),
                colors: column(&colors, a.u32(i + 7)),
                transforms: column(&transforms, a.u32(i + 8)),
            };
            if slot == 4 {
                batch.add_sprites(count, columns)?;
            } else {
                batch.set_sprites(a.u32(0), count, columns)?;
            }
        }
        6 => {
            let sprites = batch.get_sprites(a.u32(0), a.u32(1))?;
            let mut columns: [Vec<u8>; 4] = Default::default();
            for (i, column) in columns.iter_mut().enumerate() {
                if a[2 + i] == 0 {
                    continue;
                }
                let size = if i == 3 { 24 } else { 16 };
                let len = sprites
                    .len()
                    .checked_mul(size)
                    .ok_or(Error::OUT_OF_MEMORY)?;
                column
                    .try_reserve_exact(len)
                    .map_err(|_| Error::OUT_OF_MEMORY)?;
                for sprite in &sprites {
                    match i {
                        0 => {
                            column.extend(sprite.destination.into_iter().flat_map(f32::to_le_bytes))
                        }
                        1 => column.extend(sprite.source.into_iter().flat_map(u32::to_le_bytes)),
                        2 => column.extend(sprite.color.into_iter().flat_map(f32::to_le_bytes)),
                        _ => {
                            column.extend(sprite.transform.0.into_iter().flat_map(f32::to_le_bytes))
                        }
                    }
                }
            }
            return analysis::publish(
                host,
                std::array::from_fn::<_, 4, _>(|i| (a[2 + i], columns[i].as_slice())),
            );
        }
        7 => return Ok(batch.sprite_count().into()),
        8 => batch.clear(),
        _ => return Err(NOT_IMPLEMENTED),
    }
    Ok(0)
}

impl Process {
    pub(super) fn draw_sprites(
        &self,
        host: &impl Host,
        ctx: &mut d2::RenderTarget,
        a: Arguments<'_>,
    ) -> Result<u64> {
        let object = self.canvas_value(host, a[0], I::D2dSpriteBatch)?;
        let Canvas::Sprites { batch, .. } = object.as_ref() else {
            return Err(NO_INTERFACE);
        };
        let image = self.canvas_value(host, a[3], I::D2dBitmap)?;
        let Ok(filter) = interpolation(a.u32(4)) else {
            ctx.fail(d2::Error::INVALID_ARGUMENT);
            return Ok(0);
        };
        if a.u32(5) > 1 {
            ctx.fail(d2::Error::INVALID_ARGUMENT);
        } else {
            match image.drawable_bitmap() {
                Ok(bitmap) => {
                    ctx.draw_sprite_batch(batch, a.u32(1), a.u32(2), bitmap, filter, a.u32(5) != 0)
                }
                Err(error) => ctx.fail(error),
            }
        }
        Ok(0)
    }
}
