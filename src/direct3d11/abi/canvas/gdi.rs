//! The SDK profile uses Unicode LOGFONTW. A bitmap target holds a host DC
//! lease. The mutable pixel borrow ends before any guest output is published.
use super::*;

pub(in super::super) struct Bitmap {
    dc: Box<dyn dw::BitmapDc>,
    dpi: f32,
    transform: [f32; 6],
    gray: bool,
}

fn size(width: u32, height: u32) -> Result<[u32; 2]> {
    if width > i32::MAX as u32
        || height > i32::MAX as u32
        || width
            .checked_mul(4)
            .and_then(|row| row.checked_mul(height))
            .is_none()
    {
        return Err(Error::INVALID_ARGUMENT);
    }
    Ok([width, height])
}

fn logfont(host: &impl Host, address: u64) -> Result<(String, u8, dw::FontAttributes)> {
    let data = memory::read::<92>(host, address)?;
    let weight = memory::at_u32(&data, 16);
    let attributes = fonts::attrs(
        if weight == 0 { 400 } else { weight.min(999) },
        5,
        if data[20] != 0 { 2 } else { 0 },
    )?;
    let units = data[28..]
        .chunks_exact(2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .take_while(|&v| v != 0)
        .collect::<Vec<_>>();
    let name = String::from_utf16(&units).map_err(|_| Error::INVALID_ARGUMENT)?;
    Ok((name, data[23], attributes))
}

fn encode(font: &dw::Font) -> Result<[u8; 92]> {
    let mut data = [0u8; 92];
    let attrs = font.attributes;
    let simulations = font.face.simulations();
    let weight = if simulations & 1 != 0 {
        attrs.weight.max(700)
    } else {
        attrs.weight
    };
    data[16..20].copy_from_slice(&u32::from(weight).to_le_bytes());
    data[20] = u8::from(attrs.style != dw::FontStyle::Normal || simulations & 2 != 0);
    data[23] = if font.face.extended_metrics().symbol {
        2
    } else {
        1
    };
    data[24] = 4; // OUT_TT_PRECIS
    let names = font
        .informational_strings(11)?
        .unwrap_or_else(|| font.family_names.clone());
    let name = names.string(names.find_locale("en-US").unwrap_or(0), false)?;
    let mut offset = 28;
    for ch in name.chars() {
        if offset + 2 * ch.len_utf16() > 90 {
            break;
        }
        for unit in ch.encode_utf16(&mut [0; 2]) {
            data[offset..offset + 2].copy_from_slice(&unit.to_le_bytes());
            offset += 2;
        }
    }
    Ok(data)
}

impl Process {
    pub(super) fn gdi_call(
        &mut self,
        host: &mut impl Host,
        factory: &dw::Factory,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<u64> {
        match slot {
            3 | 8 | 11 => {
                let (name, charset, attrs) = logfont(host, a[0])?;
                let out = a[if slot == 3 { 1 } else { 2 }];
                memory::validate_output(host, out, memory::pointer_bytes(host))?;
                if slot == 11 {
                    let set = self.font_set(host, a[1])?;
                    let indices = set.gdi_indices(&name, charset, attrs)?;
                    return self.canvas_output(host, out, Canvas::Set(set.select(&indices)?));
                }
                let collection = if slot == 8 && a[1] != 0 {
                    self.collection(host, a[1])?
                } else {
                    if let Some(fonts) = host.dwrite_system_fonts(false)? {
                        self.refresh_system_fonts(fonts);
                    }
                    factory.system_collection()
                };
                let indices = collection.font_set().gdi_indices(&name, charset, attrs)?;
                let Some((index, font)) = indices.first().and_then(|&i| collection.font_at(i))
                else {
                    self.output_optional(host, out, None, I::WriteFont)?;
                    return Err(dw::Error::NO_FONT.into());
                };
                let font = font.clone();
                let family = Rc::new(Canvas::Family {
                    collection: Rc::new(Canvas::Collection(collection)),
                    index,
                });
                self.canvas_output(host, out, Canvas::Font { family, font })
            }
            4 => {
                let object = self.canvas_value(host, a[0], I::WriteFont)?;
                let Canvas::Font { font, family } = object.as_ref() else {
                    return Err(Error::INVALID_ARGUMENT);
                };
                let Canvas::Family { collection, .. } = family.as_ref() else {
                    return Err(Error::INVALID_ARGUMENT);
                };
                let system =
                    matches!(collection.as_ref(),Canvas::Collection(c) if c.generation().is_some());
                analysis::publish(
                    host,
                    [
                        (a[1], &encode(font)?),
                        (a[2], &u32::from(system).to_le_bytes()),
                    ],
                )
            }
            5 => {
                let face = self.face_of(host, a[0], I::WriteFontFace)?;
                memory::bytes(host, a[1], &encode(&face.font()?)?)
            }
            6 => {
                let face = host
                    .dwrite_gdi()
                    .ok_or(NOT_IMPLEMENTED)?
                    .font_from_dc(a[0])?;
                self.canvas_output(host, a[1], Canvas::Face(face))
            }
            7 => {
                memory::validate_output(host, a[3], memory::pointer_bytes(host))?;
                let dimensions = size(a.u32(1), a.u32(2))?;
                let dc = host
                    .dwrite_gdi()
                    .ok_or(NOT_IMPLEMENTED)?
                    .create_bitmap_dc(a[0], dimensions)?;
                if dc.handle() == 0 || dc.size() != dimensions {
                    return Err(Error::INVALID_ARGUMENT);
                }
                self.canvas_output(
                    host,
                    a[3],
                    Canvas::GdiBitmap(RefCell::new(Bitmap {
                        dc,
                        dpi: 1.,
                        transform: d2::Matrix::IDENTITY.0,
                        gray: false,
                    })),
                )
            }
            9 | 10 => {
                let face = self.face_of(
                    host,
                    a[0],
                    if slot == 9 {
                        I::WriteFontFace
                    } else {
                        I::WriteFont
                    },
                )?;
                memory::bytes(
                    host,
                    a[1],
                    face.font_signature().map(u32::to_le_bytes).as_flattened(),
                )
            }
            _ => Err(NOT_IMPLEMENTED),
        }
    }

    pub(super) fn bitmap_dc_call(
        &mut self,
        host: &mut impl Host,
        target: &RefCell<Bitmap>,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<u64> {
        match slot {
            3 => {
                let origin = [a.u32(0), a.u32(1)].map(f32::from_bits);
                if a.u32(2) > 2 {
                    return Err(Error::INVALID_ARGUMENT);
                }
                if a[6] != 0 {
                    memory::validate_output(host, a[6], 16)?;
                }
                let (run, _) = self.glyph_run(host, a[3])?;
                let params = self.canvas_value(host, a[4], I::WriteRenderingParams)?;
                let Canvas::Params(params) = params.as_ref() else {
                    return Err(Error::INVALID_ARGUMENT);
                };
                let settings = {
                    let state = target.borrow();
                    dw::RasterSettings {
                        transform: state.transform,
                        pixels_per_dip: state.dpi,
                        texture: if params.rendering_mode == 1 {
                            dw::TextureType::Aliased
                        } else if state.gray
                            || params.pixel_geometry == 0
                            || params.clear_type_level == 0.
                        {
                            dw::TextureType::Grayscale
                        } else {
                            dw::TextureType::ClearType
                        },
                        hinted: params.grid_fit == 2 || params.grid_fit == 0 && a.u32(2) != 0,
                    }
                };
                let analysis = run.analyze(origin, settings)?;
                target.borrow_mut().dc.bitmap()?.draw_analysis(
                    &analysis,
                    a.u32(5),
                    params.pixel_geometry == 2,
                )?;
                if a[6] != 0 {
                    memory::bytes(
                        host,
                        a[6],
                        analysis.bounds().map(i32::to_le_bytes).as_flattened(),
                    )?;
                }
                Ok(0)
            }
            4 => Ok(target.borrow().dc.handle()),
            5 => Ok(target.borrow().dpi.to_bits().into()),
            6 => {
                let dpi = f32::from_bits(a.u32(0));
                if !dpi.is_finite() || dpi <= 0. {
                    return Err(Error::INVALID_ARGUMENT);
                }
                target.borrow_mut().dpi = dpi;
                Ok(0)
            }
            7 => {
                let matrix = target.borrow().transform.map(f32::to_le_bytes);
                memory::bytes(host, a[0], matrix.as_flattened())
            }
            8 => {
                let matrix = if a[0] == 0 {
                    d2::Matrix::IDENTITY.0
                } else {
                    floats(host, a[0])?
                };
                if !matrix.iter().all(|v| v.is_finite()) {
                    return Err(Error::INVALID_ARGUMENT);
                }
                target.borrow_mut().transform = matrix;
                Ok(0)
            }
            9 => {
                let dimensions = target.borrow().dc.size().map(u32::to_le_bytes);
                memory::bytes(host, a[0], dimensions.as_flattened())
            }
            10 => {
                let size = size(a.u32(0), a.u32(1))?;
                target.borrow_mut().dc.resize(size)?;
                Ok(0)
            }
            11 => Ok(target.borrow().gray.into()),
            12 => {
                if a.u32(0) > 1 {
                    return Err(Error::INVALID_ARGUMENT);
                }
                target.borrow_mut().gray = a.u32(0) != 0;
                Ok(0)
            }
            _ => Err(NOT_IMPLEMENTED),
        }
    }
}
