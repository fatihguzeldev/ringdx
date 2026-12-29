use super::*;
use crate::directdraw::Error::InvalidParams;
use crate::graphics::Rect;

mod image;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResourceName {
    Id(u16),
    Name(String),
}
impl ResourceName {
    fn read(h: &impl Host, value: u64) -> Result<Self> {
        if let Ok(id) = u16::try_from(value) {
            Ok(Self::Id(id))
        } else {
            string(h, value).map(Self::Name)
        }
    }
}

fn resource(h: &mut impl Host, module: u64, name: u64, kind: u64) -> Result<Pixels> {
    h.texture_resource(
        module,
        ResourceName::read(h, name)?,
        ResourceName::read(h, kind)?,
    )
}

fn regions(h: &impl Host, count: u64, address: u64) -> Result<Vec<Rect>> {
    let mut rects = vec![];
    if count != 0 && address == 0 {
        return Err(POINTER);
    }
    for i in 0..u64::from(count as u32) {
        let bytes = read::<16>(h, address.checked_add(16 * i).ok_or(POINTER)?)?;
        let word = |at| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
        rects.try_reserve(1)?;
        rects.push(Rect {
            left: word(0),
            top: word(4),
            right: word(8),
            bottom: word(12),
        });
    }
    Ok(rects)
}

impl Process {
    pub(super) fn new_texture(
        &self,
        h: &mut impl Host,
        f: &Factory,
        slot: usize,
        args: &[u64],
    ) -> Result<u64> {
        let (pixels, out) = match (slot, args) {
            (10, &[p, out]) => (image::decode(h, p)?, out),
            (23, &[path, out]) => (h.texture(&string(h, path)?)?, out),
            (24, &[handle, out]) => (resource(h, handle, 0, 0)?, out),
            (24, &[module, name, kind, out]) => (resource(h, module, name, kind)?, out),
            _ => return Err(NOT_IMPL),
        };
        self.give(h, out, &f.create_texture(pixels)?)
    }

    pub(super) fn texture(
        &self,
        h: &mut impl Host,
        r: &mut impl Renderer,
        t: &Texture,
        slot: usize,
        args: &[u64],
    ) -> Result<u64> {
        match (slot, args) {
            (11, &[p]) => t.reset(Some(h.texture(&string(h, p)?)?), None)?,
            (12, &[p]) => t.reset(None, Some(h.surface(0, 0, p)?))?,
            (13, &[resource_id]) => t.reset(Some(resource(h, resource_id, 0, 0)?), None)?,
            (14, _) => {
                let (flags, rects) = match *args {
                    [pixels, palette] => (
                        (u32::from(pixels != 0) << 6) | (u32::from(palette != 0) << 7),
                        vec![],
                    ),
                    [flags, count, address] => (flags as u32, regions(h, count, address)?),
                    _ => return Err(Error::BAD_VALUE),
                };
                let source =
                    if flags & 256 == 0 && flags & 192 != 0 && t.original_surface().is_err() {
                        h.edited_texture(t.id())?
                    } else {
                        None
                    };
                t.changed(flags, rects, source.as_ref())?;
                if flags != 0 {
                    t.refresh_mips(r)?
                }
            }
            (24, []) => return h.texture_image(t.id(), t.pixels()?),
            (29, &[p]) => t.reset(Some(image::decode(h, p)?), None)?,
            (30, &[module, name, kind]) => t.reset(Some(resource(h, module, name, kind)?), None)?,
            (31, &[flags]) => {
                if flags != 0 {
                    return Err(Error::BAD_VALUE);
                }
                let dd = if let Some(dd) = t.creator() {
                    dd
                } else {
                    h.texture_draw()?
                };
                t.generate_mips(&dd, r, None)?;
            }
            (32, &[flags, out]) => {
                if flags != 0 || out == 0 {
                    return Err(InvalidParams.into());
                }
                h.publish_surface(
                    out,
                    t.original_surface()?
                        .query_interface(crate::directdraw::Version::V1),
                )?;
            }
            (33, &[importance, flags]) => t.set_cache_options(importance as i32, flags as u32)?,
            (34, &[importance, flags]) => {
                if importance == 0 || flags == 0 {
                    return Err(InvalidParams.into());
                }
                let (value, opts) = t.cache_options();
                h.publish(&[
                    Write::Bytes(importance, &value.to_le_bytes()),
                    Write::Bytes(flags, &opts.to_le_bytes()),
                ])?
            }
            (35, &[cb, ctx]) => t.set_downsample_callback(
                (cb != 0)
                    .then(|| h.texture_downsample(t.id(), cb, ctx))
                    .transpose()?,
            ),
            (36, &[cb, ctx]) => t.set_validation_callback(
                (cb != 0)
                    .then(|| h.texture_validation(t.id(), cb, ctx))
                    .transpose()?,
            ),
            _ => return Err(NOT_IMPL),
        }
        Ok(0)
    }
}
