use super::*;
use d2::{GradientExtend, GradientGamma, GradientStop, GradientStops};

const STOP_SIZE: usize = 20;

impl Process {
    pub(super) fn create_gradient(
        &mut self,
        host: &mut impl Host,
        target: &drawing::Target,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<u64> {
        let factory = target.device.factory()?.clone();
        let device = target.context.device();
        if slot == 9 {
            let gamma = match a.u32(2) {
                0 => GradientGamma::Srgb,
                1 => GradientGamma::Linear,
                _ => return Err(Error::INVALID_ARGUMENT),
            };
            let extend = match a.u32(3) {
                0 => GradientExtend::Clamp,
                1 => GradientExtend::Wrap,
                2 => GradientExtend::Mirror,
                _ => return Err(Error::INVALID_ARGUMENT),
            };
            let n = a.u32(1) as usize;
            if n == 0 {
                return Err(Error::INVALID_ARGUMENT);
            }
            let data = memory::read_vec(
                host,
                a[0],
                n.checked_mul(STOP_SIZE).ok_or(Error::OUT_OF_MEMORY)?,
            )?;
            let mut stops = Vec::new();
            stops
                .try_reserve_exact(n)
                .map_err(|_| Error::OUT_OF_MEMORY)?;
            for stop in data.chunks_exact(STOP_SIZE) {
                let float = |i| f32::from_bits(memory::at_u32(stop, i * 4));
                stops.push(GradientStop {
                    position: float(0usize),
                    color: std::array::from_fn(|i| float(i + 1)),
                });
            }
            let stops = device.create_gradient_stops_with(&stops, gamma, extend)?;
            return self.canvas_output(host, a[4], Canvas::Stops { factory, stops });
        }
        let value = self.canvas_value(host, a[2], I::D2dGradientStopCollection)?;
        let Canvas::Stops { stops, .. } = value.as_ref() else {
            return Err(NO_INTERFACE);
        };
        let brush = if slot == 10 {
            let [x, y, u, v] = floats(host, a[0])?;
            device.create_linear_gradient_brush([x, y], [u, v], stops)?
        } else {
            let [x, y, dx, dy, rx, ry] = floats(host, a[0])?;
            device.create_radial_gradient_brush(
                d2::RadialGradient {
                    center: [x, y],
                    origin_offset: [dx, dy],
                    radii: [rx, ry],
                },
                stops,
            )?
        };
        drawing::brush_properties(host, a[1], &brush)?;
        self.canvas_output(host, a[3], Canvas::Brush { factory, brush })
    }
}
pub(super) fn stops_call(
    host: &mut impl Host,
    stops: &GradientStops,
    slot: u32,
    a: Arguments<'_>,
) -> Result<u64> {
    match slot {
        4 => Ok(stops.stops().len() as u64),
        5 => {
            let count = a.u32(1) as usize;
            if count == 0 {
                return Ok(0);
            }
            memory::validate_output(
                host,
                a[0],
                count.checked_mul(STOP_SIZE).ok_or(Error::OUT_OF_MEMORY)?,
            )?;
            let mut data = Vec::new();
            data.try_reserve_exact(count)
                .map_err(|_| Error::OUT_OF_MEMORY)?;
            for stop in stops.stops().iter().take(count) {
                let [r, g, b, a] = stop.color;
                data.push([stop.position, r, g, b, a].map(f32::to_le_bytes));
            }
            data.resize(count, [[0; 4]; 5]);
            memory::bytes(host, a[0], data.as_flattened().as_flattened())
        }
        6 => Ok(stops.gamma() as u64),
        7 => Ok(stops.extend() as u64),
        _ => Err(NOT_IMPLEMENTED),
    }
}
