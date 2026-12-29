use super::*;
use std::{cell::RefCell, ops::Range, rc::Weak};

#[derive(Default)]
pub(in crate::direct3d::programmed) struct UpScratch(RefCell<Option<Rc<[u8]>>>);

impl UpScratch {
    pub(super) fn capture(&self, bytes: &[u8]) -> Result<Rc<[u8]>> {
        let mut slot = self.0.borrow_mut();
        if let Some(previous) = slot.as_mut()
            && previous.len() == bytes.len()
        {
            if let Some(dst) = Rc::get_mut(previous) {
                dst.copy_from_slice(bytes);
                return Ok(previous.clone());
            }
            // A retaining backend can keep earlier draws alive. Preserve their bytes.
            if previous.as_ref() == bytes {
                return Ok(previous.clone());
            }
        }
        let mut copy = Vec::new();
        copy.try_reserve_exact(bytes.len())
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        copy.extend_from_slice(bytes);
        Ok(slot.insert(copy.into()).clone())
    }
}

fn extent(first: u32, n: u32, stride: u32, field_end: u32, offset: u32) -> Result<usize> {
    if n == 0 {
        return Ok(offset as usize);
    }
    let last = first.checked_add(n - 1).ok_or(Error::INVALID_CALL)?;
    usize::try_from(u64::from(last) * u64::from(stride) + u64::from(field_end) + u64::from(offset))
        .map_err(|_| Error::INVALID_CALL)
}
pub(super) fn index_value(bytes: &[u8]) -> u32 {
    if bytes.len() == 2 {
        u32::from(u16::from_le_bytes(bytes.try_into().unwrap()))
    } else {
        u32::from_le_bytes(bytes.try_into().unwrap())
    }
}
pub(super) fn index_width(format: gpu::IndexWidth) -> usize {
    match format {
        gpu::IndexWidth::U16 => 2,
        gpu::IndexWidth::U32 => 4,
    }
}
pub(super) fn index_view(e: &gpu::Elements, start: u32, count: u32) -> Result<&[u8]> {
    let width = index_width(e.format);
    let first = (start as usize)
        .checked_mul(width)
        .ok_or(Error::INVALID_CALL)?;
    let len = (count as usize)
        .checked_mul(width)
        .ok_or(Error::INVALID_CALL)?;
    e.data
        .host()
        .ok_or(Error::INVALID_CALL)?
        .get(first..first.checked_add(len).ok_or(Error::INVALID_CALL)?)
        .ok_or(Error::INVALID_CALL)
}
fn fan_indices(first: u32, count: u32, src: Option<&gpu::Elements>) -> Result<gpu::Elements> {
    let src = src
        .map(|e| index_view(e, first, count).map(|bytes| (bytes, index_width(e.format))))
        .transpose()?;
    let v = |i: u32| -> u32 {
        if let Some((bytes, w)) = src {
            let j = i as usize * w;
            index_value(&bytes[j..j + w])
        } else {
            first + i
        }
    };
    let len = (count.saturating_sub(2) as usize)
        .checked_mul(12)
        .ok_or(Error::OUT_OF_MEMORY)?;
    let mut out = Vec::new();
    out.try_reserve_exact(len)
        .map_err(|_| Error::OUT_OF_MEMORY)?;
    for i in 2..count {
        // Native fans shade each face from its advancing rim vertex.
        for x in [v(i - 1), v(i), v(0)] {
            out.extend_from_slice(&x.to_le_bytes())
        }
    }
    Ok(gpu::Elements {
        data: gpu::BufferData::Host(out.into()),
        byte_offset: 0,
        format: gpu::IndexWidth::U32,
    })
}

/// A source revision and range uniquely determine the lowered triangle-list indices.
#[derive(Default)]
pub(in crate::direct3d::programmed) struct Fans(Option<Fan>);
struct Fan {
    first: u32,
    count: u32,
    source: Option<(Weak<[u8]>, gpu::IndexWidth)>,
    result: gpu::Elements,
}
impl Fans {
    pub(super) fn expand(
        &mut self,
        first: u32,
        count: u32,
        source: Option<&gpu::Elements>,
        limit: u64,
    ) -> Result<gpu::Elements> {
        if let Some(cached) = &self.0
            && (cached.first, cached.count) == (first, count)
            && match (&cached.source, source) {
                (None, None) => true,
                (Some((data, format)), Some(src)) => {
                    *format == src.format && data.ptr_eq(&Rc::downgrade(src.data.host().unwrap()))
                }
                _ => false,
            }
        {
            return Ok(cached.result.clone());
        }
        if u64::from(count.saturating_sub(2)) * 12 > limit {
            return Err(Error::OUT_OF_VIDEO_MEMORY);
        }
        let result = fan_indices(first, count, source)?;
        self.0 = Some(Fan {
            first,
            count,
            source: source.map(|s| (Rc::downgrade(s.data.host().unwrap()), s.format)),
            result: result.clone(),
        });
        Ok(result)
    }
}
impl Device {
    pub(super) fn resolve_streams(
        &self,
        backend: &mut impl gpu::Backend,
        layout: &VertexLayout,
        vertices: Range<u32>,
        instances: u32,
        user: Option<(Input, u32)>,
    ) -> Result<Vec<gpu::Stream>> {
        let mut streams = Vec::new();
        let mut extents = [0u32; 16];
        for f in layout.attributes() {
            let slot = f.stream as usize;
            extents[slot] = extents[slot].max(u32::from(f.offset) + u32::from(f.format.bytes()))
        }
        for (slot, size) in extents.into_iter().enumerate().filter(|p| p.1 != 0) {
            let (data, offset, stride) = if let Some((bytes, stride)) = user.as_ref() {
                let stride = *stride;
                if slot != 0
                    || self.state.frequency[slot] != 1
                    || stride > self.factory.limits().stride
                {
                    return Err(Error::INVALID_CALL);
                }
                let end = extent(
                    vertices.start,
                    vertices.end - vertices.start,
                    stride,
                    size,
                    0,
                )?;
                (
                    gpu::BufferData::Host(bytes.retain(
                        end,
                        &self.up_vertices,
                        self.factory.limits().buffer_bytes,
                    )?),
                    0,
                    stride,
                )
            } else {
                let s = self.state.streams[slot]
                    .as_ref()
                    .ok_or(Error::INVALID_CALL)?;
                self.check_processing_buffer(&s.buffer)?;
                (s.buffer.geometry()?, s.offset, s.stride)
            };
            let f = self.state.frequency[slot];
            let divisor = f & 0x3fff_ffff;
            let per_instance = f >> 30 == 2;
            if per_instance && self.state.frequency[0] >> 30 != 1 {
                return Err(Error::INVALID_CALL);
            }
            let (first, n) = if per_instance {
                (0, instances.div_ceil(divisor))
            } else if f >> 30 == 0 && divisor > 1 {
                (
                    vertices.start / divisor,
                    vertices.end.div_ceil(divisor) - vertices.start / divisor,
                )
            } else {
                (vertices.start, vertices.end - vertices.start)
            };
            if extent(first, n, stride, size, offset)? > data.size() as usize {
                return Err(Error::INVALID_CALL);
            }
            let (data, offset, stride) = if divisor > 1 && (per_instance || f >> 30 == 0) {
                // A native divider repeats each source record. Materialize only streams whose rate the GPU cannot express.
                let n = if per_instance {
                    instances
                } else {
                    vertices.end
                };
                let bytes = (n as usize)
                    .checked_mul(size as usize)
                    .ok_or(Error::OUT_OF_MEMORY)?;
                if bytes as u64 > self.factory.limits().buffer_bytes {
                    return Err(Error::OUT_OF_VIDEO_MEMORY);
                }
                let packed = match data {
                    gpu::BufferData::Device(memory) => gpu::BufferData::Device(backend.gather(
                        &memory,
                        gpu::Gather::Repeat {
                            offset,
                            stride,
                            bytes: size,
                            count: n,
                            divisor,
                        },
                    )?),
                    gpu::BufferData::Host(data) => {
                        let mut packed = Vec::new();
                        packed
                            .try_reserve_exact(bytes)
                            .map_err(|_| Error::OUT_OF_MEMORY)?;
                        for i in 0..n {
                            let start = offset as usize + (i / divisor) as usize * stride as usize;
                            packed.extend_from_slice(&data[start..start + size as usize])
                        }
                        gpu::BufferData::Host(packed.into())
                    }
                };
                (packed, 0, size)
            } else {
                (data, offset, stride)
            };
            streams.push(gpu::Stream {
                slot: slot as u32,
                data,
                byte_offset: offset,
                stride,
                per_instance,
            })
        }
        Ok(streams)
    }
}
