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

impl Process {
    pub(super) fn transformed_image_source(
        &mut self,
        host: &mut impl Host,
        target: &Target,
        a: Arguments<'_>,
    ) -> Result<u64> {
        memory::validate_output(host, a[2], memory::pointer_bytes(host))?;
        let original = self.canvas_value(host, a[0], I::D2dImageSource)?;
        let Canvas::ImageSource { source, .. } = original.as_ref() else {
            return Err(Error::INVALID_ARGUMENT);
        };
        let [orientation, x, y, interpolation_mode, options] = words(host, a[1])?;
        if options > 1 {
            return Err(Error::INVALID_ARGUMENT);
        }
        let view = target.context.device().create_transformed_image_source(
            source,
            d2::ImageTransform {
                orientation,
                scale: [x, y].map(f32::from_bits),
                interpolation_mode,
                disable_dpi_scale: options == 1,
            },
        )?;
        self.canvas_output(
            host,
            a[2],
            Canvas::TransformedImageSource {
                factory: target.device.factory()?.clone(),
                original,
                view,
            },
        )
    }
}

pub(super) fn properties(host: &mut impl Host, view: &d2::ImageView, out: u64) -> Result<u64> {
    let properties = view.properties();
    let [x, y] = properties.scale.map(f32::to_bits);
    memory::bytes(
        host,
        out,
        [
            properties.orientation,
            x,
            y,
            properties.interpolation_mode,
            u32::from(properties.disable_dpi_scale),
        ]
        .map(u32::to_le_bytes)
        .as_flattened(),
    )
}

impl Process {
    pub(super) fn dxgi_image_source(
        &mut self,
        host: &mut impl Host,
        target: &Target,
        a: Arguments<'_>,
    ) -> Result<u64> {
        memory::validate_output(host, a[4], memory::pointer_bytes(host))?;
        if !(1..=3).contains(&a.u32(1)) || a.u32(3) > 1 {
            return Err(Error::INVALID_ARGUMENT);
        }
        let properties = d2::DxgiImageProperties {
            color_space: a.u32(2),
            low_quality_primary_conversion: a.u32(3) != 0,
        };
        let device = target.context.device();
        let source = match properties.color_space {
            0 if a.u32(1) == 1 => {
                let ptr = memory::pointer(host, a[0])?;
                let view =
                    self.surface_bitmap(host, ptr, &target.device, [0; 4], Some((0, None)))?;
                device.create_image_source_from_dxgi(
                    std::slice::from_ref(view.bitmap()?),
                    properties,
                )?
            }
            5..=11 => {
                let count = a.u32(1);
                let mut planes = Vec::with_capacity(3);
                for ptr in memory::pointers(host, a[0], count)? {
                    self.bitmap_surface(host, ptr?)?.video_planes(
                        device,
                        count == 1,
                        &mut planes,
                    )?;
                }
                device.create_image_source_from_dxgi(&planes, properties)?
            }
            _ => return Err(d2::Error::UNSUPPORTED_PIXEL_FORMAT.into()),
        };
        self.canvas_output(
            host,
            a[4],
            Canvas::ImageSource {
                factory: target.device.factory()?.clone(),
                source,
            },
        )
    }
}
