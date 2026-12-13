//! Agility 620 pattern writes are copy destinations. Raw values repeat in
//! address order. Formatted values use the corresponding component encoding.
mod texture;
use super::{Buffer, Command, CommandList, Error, QueueType, ResourceState, Result};
use crate::{
    direct3d::d3d12::state::GroupStates,
    graphics::{BlitCompletion, Renderer, TypedFormat, modern::Predicate},
};
pub(crate) use texture::TextureClear;
pub(super) use texture::TextureFill;

pub(crate) struct Fill {
    pub buffer: Buffer,
    pub offset: u32,
    pub value: [u32; 4],
    pub format: u32,
    pub width: u32,
    pub count: u32,
}

#[derive(Clone, Copy)]
struct Pattern {
    data: [u32; 4],
    width: u32,
}

impl Pattern {
    fn raw(mut data: [u32; 4], width: u32) -> Result<Self> {
        data[0] = match width {
            1 => (data[0] & 255) * 0x01010101,
            2 => (data[0] & 65535) * 0x10001,
            4 | 8 | 12 | 16 => data[0],
            _ => return Err(Error::INVALID_ARGUMENT),
        };
        Ok(Self { data, width })
    }

    fn typed(format: u32, mut values: [u32; 4]) -> Result<Self> {
        let format = match format {
            29 | 91 | 93 => {
                for value in &mut values[..3] {
                    let f = f32::from_bits(*value);
                    *value = if f <= 0.0031308 {
                        12.92 * f
                    } else {
                        1.055 * f.powf(1. / 2.4) - 0.055
                    }
                    .to_bits();
                }
                match format {
                    29 => 28,
                    91 => 87,
                    _ => 88,
                }
            }
            65 => {
                values[0] = values[3];
                61
            }
            67 => return Self::raw([shared_exponent(values), 0, 0, 0], 4),
            85 | 86 | 115 => {
                let packed = match format {
                    85 => TypedFormat::Bgr565Unorm,
                    86 => TypedFormat::Bgra5551Unorm,
                    _ => TypedFormat::Bgra4444Unorm,
                };
                let word = packed.encode_packed16(values.map(f32::from_bits));
                return Self::raw([word.into(), 0, 0, 0], 2);
            }
            other => other,
        };
        let typed = TypedFormat::buffer_format(format).ok_or(Error::INVALID_ARGUMENT)?;
        let view = typed.buffer_view().ok_or(Error::INVALID_ARGUMENT)?;
        let (data, _) = view.clear_pattern(values, !typed.is_integer());
        Ok(Self {
            data,
            width: typed.bytes_per_pixel(),
        })
    }

    fn words(&self) -> &[u32] {
        &self.data[..self.width.div_ceil(4) as usize]
    }
}

fn shared_exponent(values: [u32; 4]) -> u32 {
    let rgb = values.map(|bits| {
        let f = f32::from_bits(bits);
        if f.is_nan() { 0. } else { f.clamp(0., 65408.) }
    });
    let largest = rgb[0].max(rgb[1]).max(rgb[2]);
    let mut exponent = (largest.to_bits() >> 23).saturating_sub(111);
    let mut scale = f32::from_bits((151 - exponent) << 23);
    if (largest * scale).round_ties_even() >= 512. {
        exponent += 1;
        scale *= 0.5;
    }
    let [r, g, b, _] = rgb.map(|v| (v * scale).round_ties_even() as u32);
    r | g << 9 | b << 18 | exponent << 27
}

pub(in crate::direct3d::d3d12) struct BufferFill {
    buffer: Buffer,
    range: std::ops::Range<u32>,
    pattern: Pattern,
}

impl CommandList {
    pub(crate) fn fill_buffers(&mut self, fills: Vec<Fill>) -> Result<()> {
        if !matches!(self.kind(), QueueType::Direct | QueueType::Compute) || self.pass.is_some() {
            return Err(Error::INVALID_ARGUMENT);
        }
        for Fill {
            buffer,
            offset,
            value,
            format,
            width,
            count,
        } in fills
        {
            let pattern = if format == 0 {
                Pattern::raw(value, width)?
            } else if width == 0 {
                Pattern::typed(format, value)?
            } else {
                return Err(Error::INVALID_ARGUMENT);
            };
            if !self.device().same_device(buffer.device())
                || !offset.is_multiple_of(pattern.width.min(4))
                || pattern.width == 12 && buffer.memory().tiled_resource().is_some()
            {
                return Err(Error::INVALID_ARGUMENT);
            }
            let remaining = buffer
                .size()
                .checked_sub(offset)
                .ok_or(Error::INVALID_ARGUMENT)?;
            let bytes = pattern.width * count.min(remaining / pattern.width);
            if bytes != 0 {
                let start = buffer.offset(offset, bytes)?;
                self.record(Ok(Command::Fill(BufferFill {
                    buffer,
                    range: start..start + bytes,
                    pattern,
                })));
            }
        }
        Ok(())
    }
}

impl BufferFill {
    pub(in crate::direct3d::d3d12) fn validate<'a>(
        &'a self,
        states: &mut GroupStates<'a>,
        renderer: &impl Renderer,
    ) -> Result<()> {
        if !renderer.supports_pattern_clear() {
            return Err(Error::UNSUPPORTED);
        }
        states.access_buffer_range(&self.buffer, ResourceState::COPY_DEST, self.range.clone())
    }
    pub(in crate::direct3d::d3d12) fn encode(
        &self,
        renderer: &mut impl Renderer,
        predicate: Option<&Predicate>,
        deliver: &mut impl FnMut(BlitCompletion),
    ) -> Result<()> {
        renderer.clear_modern_buffer_pattern(
            self.buffer.memory(),
            self.range.clone(),
            self.pattern.words(),
            predicate,
        )?;
        self.buffer
            .publish_mapped(renderer, self.range.clone(), deliver)
    }
}

#[test]
fn clear_patterns_convert_by_component_and_repeat_small_elements() {
    let floats = [0.5f32, 0., 1., 1.].map(f32::to_bits);
    assert_eq!(Pattern::typed(29, floats).unwrap().words(), &[0xffff00bc]);
    assert_eq!(Pattern::typed(65, floats).unwrap().words(), &[u32::MAX]);
    assert_eq!(
        Pattern::typed(30, [0x1ff, 0x100, 7, 1]).unwrap().words(),
        &[0x010700ff]
    );
    assert_eq!(
        Pattern::typed(85, [1f32.to_bits(); 4]).unwrap().words(),
        &[u32::MAX]
    );
    assert_eq!(
        shared_exponent([6.25f32, 12.5, 3.125, 0.].map(f32::to_bits)),
        200 | 400 << 9 | 100 << 18 | 19 << 27
    );
    assert_eq!(
        Pattern::raw([0x12345678; 4], 2).unwrap().words(),
        &[0x56785678]
    );
    assert_eq!(Pattern::raw([1, 2, 3, 4], 12).unwrap().words(), &[1, 2, 3]);
}
