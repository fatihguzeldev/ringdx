//! Guest print streams belong to the host. The renderer provides a closed
//! list of page commands and never allocates a printer surface.
use super::super::{D2dPrintProperties, D2dPrintTarget};
use super::*;

const CLOSED: Error = Error(0x8899_002b);

pub(in super::super) struct Control {
    device: d2::Device,
    target: RefCell<Option<Box<dyn D2dPrintTarget>>>,
}
impl Process {
    pub(super) fn create_print_control(
        &mut self,
        host: &mut impl Host,
        device: &d2::Device,
        a: Arguments<'_>,
    ) -> Result<u64> {
        memory::validate_output(host, a[3], memory::pointer_bytes(host))?;
        let properties = if a[2] == 0 {
            None
        } else {
            let bytes = memory::read::<12>(host, a[2])?;
            let p = D2dPrintProperties {
                font_subset: memory::at_u32(&bytes, 0),
                raster_dpi: f32::from_bits(memory::at_u32(&bytes, 4)),
                color_space: memory::at_u32(&bytes, 8),
            };
            if p.font_subset > 2
                || !p.raster_dpi.is_finite()
                || p.raster_dpi <= 0.
                || p.color_space > 2
            {
                return Err(Error::INVALID_ARGUMENT);
            }
            Some(p)
        };
        let target = host.d2d_print_target(a[0], a[1], properties)?;
        self.canvas_output(
            host,
            a[3],
            Canvas::Print(Control {
                device: device.clone(),
                target: RefCell::new(Some(target)),
            }),
        )
    }
    pub(super) fn print_call(
        &mut self,
        host: &mut impl Host,
        control: &Control,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<u64> {
        let mut current = control
            .target
            .try_borrow_mut()
            .map_err(|_| Error::INVALID_CALL)?;
        let job = current.as_mut().ok_or(CLOSED)?;
        match slot {
            3 => {
                let size = point(a[1]);
                if size.iter().any(|v| !v.is_finite() || *v <= 0.) {
                    return Err(Error::INVALID_ARGUMENT);
                }
                let commands = self.canvas_value(host, a[0], I::D2dCommandList)?;
                let Canvas::Commands { list, .. } = commands.as_ref() else {
                    return Err(Error::INVALID_ARGUMENT);
                };
                list.validate_source(&control.device)?;
                for output in [a[3], a[4]] {
                    if output != 0 {
                        memory::validate_output(host, output, 8)?;
                    }
                }
                let mut tags = [0; 2];
                let result = job.add_page(list, size, a[2], &mut tags);
                for (output, tag) in [a[3], a[4]].into_iter().zip(tags) {
                    if output != 0 {
                        memory::bytes(host, output, &tag.to_le_bytes())?;
                    }
                }
                result?;
            }
            4 => {
                job.close()?;
                current.take();
            }
            _ => return Err(NOT_IMPLEMENTED),
        }
        Ok(0)
    }
}
