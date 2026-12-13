use super::*;

impl Process {
    pub(super) fn context_image_source(
        &mut self,
        host: &mut impl Host,
        target: &Target,
        a: Arguments<'_>,
    ) -> Result<u64> {
        memory::validate_output(host, a[3], memory::pointer_bytes(host))?;
        if a[0] == 0 {
            return Err(POINTER);
        }
        let loading = match a.u32(1) {
            0 => d2::ImageLoading::Eager,
            1 => d2::ImageLoading::ReleaseSource,
            2 => d2::ImageLoading::OnDemand,
            _ => return Err(Error::INVALID_ARGUMENT),
        };
        let mode = (a.u32(2) != 0).then(|| alpha(a.u32(2))).transpose()?;
        let source = target.context.device().create_image_source_from_wic(
            host.d2d_wic_source(a[0])?,
            loading,
            mode,
        )?;
        self.canvas_output(
            host,
            a[3],
            Canvas::ImageSource {
                factory: target.device.factory()?.clone(),
                source,
            },
        )
    }
}

pub(super) fn call(
    host: &mut impl Host,
    source: &d2::ImageSource,
    slot: u32,
    a: Arguments<'_>,
) -> Result<u64> {
    match slot {
        4 => source.offer_resources()?,
        5 => {
            if a[0] != 0 {
                memory::validate_output(host, a[0], 4)?;
            }
            let discarded = u32::from(source.try_reclaim_resources()?);
            if a[0] != 0 {
                memory::bytes(host, a[0], &discarded.to_le_bytes())?;
            }
        }
        6 | 7 => {
            let area = (a[0] != 0).then(|| words(host, a[0])).transpose()?;
            if slot == 6 {
                source.ensure_cached(area)?;
            } else {
                source.trim_cache(area)?;
            }
        }
        8 => {
            let size = memory::pointer_bytes(host);
            memory::validate_output(host, a[0], size)?;
            if let Some(source) = source.wic_source() {
                host.d2d_publish_wic_source(source, a[0])?;
            } else {
                memory::bytes(host, a[0], &[0; 8][..size])?;
            }
        }
        _ => return Err(NOT_IMPLEMENTED),
    }
    Ok(0)
}
