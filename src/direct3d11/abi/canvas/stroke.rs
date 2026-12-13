//! Stroke descriptors are immutable. The native geometry owns validation,
//! transform order, and the tessellation cache shared with drawing calls.
use super::*;
use d2::geometry::{Cap, Dash, Join, StrokeStyle, StrokeStyleDesc, StrokeTransform};

fn cap(value: u32) -> Result<Cap> {
    match value {
        0 => Ok(Cap::Flat),
        1 => Ok(Cap::Square),
        2 => Ok(Cap::Round),
        3 => Ok(Cap::Triangle),
        _ => Err(Error::INVALID_ARGUMENT),
    }
}
impl Process {
    pub(super) fn stroke_style(
        &self,
        host: &impl Host,
        address: u64,
    ) -> Result<Option<StrokeStyle>> {
        if address == 0 {
            return Ok(None);
        }
        let value = self.canvas_value(host, address, I::D2dStrokeStyle)?;
        let Canvas::Stroke { style, .. } = value.as_ref() else {
            return Err(NO_INTERFACE);
        };
        Ok(Some(style.clone()))
    }
    pub(super) fn create_stroke(
        &mut self,
        host: &mut impl Host,
        factory: &Rc<Canvas>,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<u64> {
        let Canvas::Drawing(f, _) = factory.as_ref() else {
            return Err(NO_INTERFACE);
        };
        let [start, end, dash_cap, join, miter, dash, offset] = words(host, a[0])?;
        let transform = if slot == 11 {
            StrokeTransform::Normal
        } else {
            match u32::from_le_bytes(memory::read(host, a[0].checked_add(28).ok_or(POINTER)?)?) {
                0 => StrokeTransform::Normal,
                1 => StrokeTransform::Fixed,
                2 => StrokeTransform::Hairline,
                _ => return Err(Error::INVALID_ARGUMENT),
            }
        };
        let join = match join {
            0 => Join::Miter,
            1 => Join::Bevel,
            2 => Join::Round,
            3 => Join::MiterOrBevel,
            _ => return Err(Error::INVALID_ARGUMENT),
        };
        let dash = match dash {
            0 => Dash::Solid,
            1 => Dash::Dash,
            2 => Dash::Dot,
            3 => Dash::DashDot,
            4 => Dash::DashDotDot,
            5 if a.u32(2) > 0 => {
                let n = a.u32(2) as usize;
                let data =
                    memory::read_vec(host, a[1], n.checked_mul(4).ok_or(Error::OUT_OF_MEMORY)?)?;
                let mut dashes = Vec::new();
                dashes
                    .try_reserve_exact(n)
                    .map_err(|_| Error::OUT_OF_MEMORY)?;
                dashes.extend(
                    data.chunks_exact(4)
                        .map(|b| f32::from_le_bytes(b.try_into().unwrap())),
                );
                Dash::Custom(dashes)
            }
            _ => return Err(Error::INVALID_ARGUMENT),
        };
        let style = f.create_transformed_stroke_style(
            StrokeStyleDesc {
                start: cap(start)?,
                end: cap(end)?,
                dash_cap: cap(dash_cap)?,
                join,
                miter_limit: f32::from_bits(miter),
                dash,
                dash_offset: f32::from_bits(offset),
            },
            transform,
        )?;
        self.canvas_output(
            host,
            a[3],
            Canvas::Stroke {
                factory: factory.clone(),
                style,
            },
        )
    }
    pub(super) fn stroke_call(
        &mut self,
        host: &mut impl Host,
        factory: &Rc<Canvas>,
        style: &StrokeStyle,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<u64> {
        let d = style.desc();
        let values = match &d.dash {
            Dash::Custom(v) => v.as_slice(),
            _ => &[],
        };
        Ok(match slot {
            3 => return self.canvas_reference(host, a[0], factory),
            4 => d.start as u64,
            5 => d.end as u64,
            6 => d.dash_cap as u64,
            7 => d.miter_limit.to_bits().into(),
            8 => d.join as u64,
            9 => d.dash_offset.to_bits().into(),
            10 => match d.dash {
                Dash::Solid => 0,
                Dash::Dash => 1,
                Dash::Dot => 2,
                Dash::DashDot => 3,
                Dash::DashDotDot => 4,
                Dash::Custom(_) => 5,
            },
            11 => values.len() as u64,
            12 => {
                let count = a.u32(1) as usize;
                if count == 0 {
                    return Ok(0);
                }
                memory::validate_output(
                    host,
                    a[0],
                    count.checked_mul(4).ok_or(Error::OUT_OF_MEMORY)?,
                )?;
                let mut bytes = Vec::new();
                bytes
                    .try_reserve_exact(count)
                    .map_err(|_| Error::OUT_OF_MEMORY)?;
                bytes.extend(values.iter().copied().take(count).map(f32::to_le_bytes));
                bytes.resize(count, [0; 4]);
                return memory::bytes(host, a[0], bytes.as_flattened());
            }
            13 => style.transform_type() as u64,
            _ => return Err(NOT_IMPLEMENTED),
        })
    }
}
