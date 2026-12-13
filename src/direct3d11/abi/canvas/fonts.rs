use super::*;

pub(super) fn name(host: &impl Host, address: u64) -> Result<String> {
    let mut units = Vec::new();
    // A name cannot exceed the length field of an OpenType name record.
    for i in 0..=u16::MAX {
        let unit = u16::from_le_bytes(memory::read(
            host,
            address.checked_add(u64::from(i) * 2).ok_or(POINTER)?,
        )?);
        if unit == 0 {
            return String::from_utf16(&units).map_err(|_| Error::INVALID_ARGUMENT);
        }
        units.try_reserve(1).map_err(|_| Error::OUT_OF_MEMORY)?;
        units.push(unit);
    }
    Err(Error::INVALID_ARGUMENT)
}

pub(super) fn string(host: &mut impl Host, address: u64, count: u32, value: &str) -> Result<u64> {
    memory::bytes(host, address, &string_bytes(count, value)?)
}
pub(super) fn string_bytes(count: u32, value: &str) -> Result<Vec<u8>> {
    let n = value.encode_utf16().count();
    if n >= count as usize {
        return Err(dw::Error::INSUFFICIENT_BUFFER.into());
    }
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact((n + 1) * 2)
        .map_err(|_| Error::OUT_OF_MEMORY)?;
    bytes.extend(value.encode_utf16().chain([0]).flat_map(u16::to_le_bytes));
    Ok(bytes)
}

pub(super) fn attrs(weight: u32, stretch: u32, style: u32) -> Result<dw::FontAttributes> {
    if !(1..=999).contains(&weight) || !(1..=9).contains(&stretch) {
        return Err(Error::INVALID_ARGUMENT);
    }
    Ok(dw::FontAttributes {
        weight: weight as u16,
        stretch: stretch as u8,
        style: match style {
            0 => dw::FontStyle::Normal,
            1 => dw::FontStyle::Oblique,
            2 => dw::FontStyle::Italic,
            _ => return Err(Error::INVALID_ARGUMENT),
        },
    })
}

fn grid(
    host: &impl Host,
    face: &dw::FontFace,
    a: Arguments<'_>,
    natural: bool,
) -> Result<dw::MetricGrid> {
    let transform = if a[2] == 0 {
        [1., 0., 0., 1., 0., 0.]
    } else {
        floats::<6>(host, a[2])?
    };
    Ok(dw::MetricGrid::gdi(
        face,
        f32::from_bits(a.u32(0)),
        f32::from_bits(a.u32(1)),
        transform,
        natural,
    )?)
}

fn metrics(
    host: &mut impl Host,
    address: u64,
    face: &dw::FontFace,
    extended: bool,
    grid: dw::MetricGrid,
) -> Result<u64> {
    let m = face.metrics();
    let u = m.underline.unwrap_or_default();
    let s = m.strikeout.unwrap_or_default();
    let x = |v| grid.fit(v, false).clamp(i16::MIN.into(), i16::MAX.into()) as i16 as u16;
    let y = |v| grid.fit(v, true).clamp(i16::MIN.into(), i16::MAX.into()) as i16 as u16;
    let h = |v| grid.fit(v, true).clamp(0, u16::MAX.into()) as u16;
    let mut fields = [0u16; 24];
    fields[..10].copy_from_slice(&[
        m.units_per_em,
        h(m.ascent),
        h(-m.descent),
        y(m.leading),
        h(m.cap_height.unwrap_or_default()),
        h(m.x_height.unwrap_or_default()),
        y(u.offset),
        h(u.thickness),
        y(s.offset),
        h(s.thickness),
    ]);
    if extended {
        let e = face.extended_metrics();
        let b = m.bounds.unwrap_or_default();
        fields[10..14].copy_from_slice(&[x(b.x_min), y(b.y_max), x(b.x_max), y(b.y_min)]);
        for (i, v) in e.subscript.into_iter().chain(e.superscript).enumerate() {
            fields[14 + i] = if i % 2 == 0 { x(v.into()) } else { y(v.into()) };
        }
        fields[22] = u16::from(e.typographic);
    }
    memory::bytes(
        host,
        address,
        &fields.map(u16::to_le_bytes).as_flattened()[..if extended { 48 } else { 20 }],
    )
}

fn ranges(host: &mut impl Host, a: Arguments<'_>, face: &dw::FontFace) -> Result<u64> {
    let ranges = face.unicode_ranges();
    let count = ranges.len() as u32;
    if a.u32(0) < count {
        memory::bytes(host, a[2], &count.to_le_bytes())?;
        return Err(dw::Error::INSUFFICIENT_BUFFER.into());
    }
    let bytes: Vec<_> = ranges
        .iter()
        .flat_map(|r| [*r.start(), *r.end()])
        .flat_map(u32::to_le_bytes)
        .collect();
    analysis::publish(host, [(a[1], &bytes), (a[2], &count.to_le_bytes())])
}

fn glyph_metrics(
    host: &mut impl Host,
    a: Arguments<'_>,
    face: &dw::FontFace,
    gdi: bool,
) -> Result<u64> {
    let (grid, start) = if gdi {
        (grid(host, face, a, a[3] != 0)?, 4)
    } else {
        (Default::default(), 0)
    };
    let n = a.u32(start + 1);
    if n == 0 {
        return Ok(0);
    }
    let out = a[start + 2];
    memory::validate_output(
        host,
        out,
        (n as usize).checked_mul(28).ok_or(Error::OUT_OF_MEMORY)?,
    )?;
    let ids = layout::utf16(host, a[start], n)?;
    let mut values = Vec::new();
    values
        .try_reserve_exact(ids.len())
        .map_err(|_| Error::OUT_OF_MEMORY)?;
    values.resize(ids.len(), dw::DesignMetrics::default());
    face.glyph_metrics(&ids, grid, &mut values)?;
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(ids.len())
        .map_err(|_| Error::OUT_OF_MEMORY)?;
    for m in values {
        bytes.push(
            [
                m.left as u32,
                m.width,
                m.right as u32,
                m.top as u32,
                m.height,
                m.bottom as u32,
                m.origin_y as u32,
            ]
            .map(u32::to_le_bytes),
        );
    }
    memory::bytes(host, out, bytes.as_flattened().as_flattened())
}

pub(super) fn found(host: &mut impl Host, a: Arguments<'_>, result: Option<usize>) -> Result<u64> {
    pair(
        host,
        a[1],
        a[2],
        [
            result.unwrap_or(u32::MAX as usize) as u32,
            u32::from(result.is_some()),
        ],
    )
}

pub(super) fn family_model(model: u32) -> Result<dw::FamilyModel> {
    match model {
        0 => Ok(dw::FamilyModel::Typographic),
        1 => Ok(dw::FamilyModel::WeightStretchStyle),
        _ => Err(Error::INVALID_ARGUMENT),
    }
}

impl Process {
    fn recommended_mode(
        &self,
        host: &mut impl Host,
        face: &dw::FontFace,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<u64> {
        let f = |i| f32::from_bits(a.u32(i));
        let identity = [1., 0., 0., 1., 0., 0.];
        let (dpi, m, threshold, measuring, params, out) = if slot == 15 {
            if a[3] == 0 {
                memory::bytes(host, a[4], &0u32.to_le_bytes())?;
                return Err(Error::INVALID_ARGUMENT);
            }
            ([96. * f(1); 2], identity, 0, a.u32(2), a[3], a[4])
        } else {
            let transform = if a[3] == 0 {
                identity
            } else {
                floats(host, a[3])?
            };
            let (params, out) = if slot == 27 { (0, a[7]) } else { (a[7], a[8]) };
            ([f(1), f(2)], transform, a.u32(5), a.u32(6), params, out)
        };
        let params = if params == 0 {
            dw::RenderingParams::default()
        } else {
            let object = self.canvas_value(host, params, I::WriteRenderingParams)?;
            let Canvas::Params(p) = object.as_ref() else {
                return Err(NO_INTERFACE);
            };
            *p
        };
        let (mode, grid) =
            face.recommended_rendering_mode(f(0), dpi, m, threshold, measuring, params)?;
        let mode = if slot != 44 && mode == 7 { 5 } else { mode };
        if slot >= 34 {
            analysis::publish(
                host,
                [(out, &mode.to_le_bytes()), (a[9], &grid.to_le_bytes())],
            )
        } else {
            memory::bytes(host, out, &mode.to_le_bytes())
        }
    }
    pub(super) fn font_call(
        &mut self,
        host: &mut impl Host,
        value: &Rc<Canvas>,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<u64> {
        match value.as_ref() {
            Canvas::Collection(c) => match slot {
                3 => Ok(c.families().len() as u64),
                7 | 12 => self.canvas_output(host, a[0], Canvas::Set(c.font_set())),
                11 => Ok(c.model() as u64),
                10 => {
                    let name = name(host, a[0])?;
                    let axes = axes::read(host, a[1], a.u32(2))?;
                    let (family, list) = if let Some(index) = c.find_family_name(&name) {
                        let family = Rc::new(Canvas::Family {
                            collection: value.clone(),
                            index,
                        });
                        (family, c.family_set(index)?.matching_axes(None, &axes)?)
                    } else {
                        (value.clone(), c.font_set().select(&[])?)
                    };
                    self.canvas_output(host, a[3], Canvas::List { family, list })
                }
                4 | 8 | 9 => {
                    let i = a.u32(0) as usize;
                    c.families().get(i).ok_or(Error::INVALID_ARGUMENT)?;
                    self.canvas_output(
                        host,
                        a[1],
                        Canvas::Family {
                            collection: value.clone(),
                            index: i,
                        },
                    )
                }
                5 => {
                    let key = name(host, a[0])?;
                    found(host, a, c.find_family_name(&key))
                }
                6 => {
                    let object = self.canvas_value(host, a[0], I::WriteFontFace)?;
                    let Canvas::Face(face) = object.as_ref() else {
                        return Err(Error::INVALID_ARGUMENT);
                    };
                    let (index, font) = c.font_for_face(face).ok_or(dw::Error::NO_FONT)?;
                    let family = Rc::new(Canvas::Family {
                        collection: value.clone(),
                        index,
                    });
                    self.canvas_output(
                        host,
                        a[1],
                        Canvas::Font {
                            family,
                            font: font.clone(),
                        },
                    )
                }
                _ => Err(NOT_IMPLEMENTED),
            },
            Canvas::Family { collection, index } => {
                let Canvas::Collection(c) = collection.as_ref() else {
                    unreachable!()
                };
                let family = &c.families()[*index];
                match slot {
                    3 => self.canvas_reference(host, a[0], collection),
                    4 => Ok(family.fonts().len() as u64),
                    9 => Ok(if (a.u32(0) as usize) < family.fonts().len() {
                        2
                    } else {
                        0
                    }),
                    11 => {
                        let font = family
                            .fonts()
                            .get(a.u32(0) as usize)
                            .ok_or(Error::INVALID_ARGUMENT)?;
                        self.canvas_output(host, a[1], Canvas::Reference(font.face.clone()))
                    }
                    5 | 7 | 10 => {
                        let (font, out) = if slot != 7 {
                            (
                                family
                                    .fonts()
                                    .get(a.u32(0) as usize)
                                    .ok_or(Error::INVALID_ARGUMENT)?,
                                a[1],
                            )
                        } else {
                            (
                                family.first_match(attrs(a.u32(0), a.u32(1), a.u32(2))?),
                                a[3],
                            )
                        };
                        self.canvas_output(
                            host,
                            out,
                            Canvas::Font {
                                family: value.clone(),
                                font: font.clone(),
                            },
                        )
                    }
                    6 => self.canvas_output(host, a[0], Canvas::Strings(family.names().clone())),
                    13 => self.canvas_output(host, a[0], Canvas::Set(c.family_set(*index)?)),
                    12 => {
                        let axes = axes::read(host, a[0], a.u32(1))?;
                        let list = c.family_set(*index)?.matching_axes(None, &axes)?;
                        self.canvas_output(
                            host,
                            a[2],
                            Canvas::List {
                                family: value.clone(),
                                list,
                            },
                        )
                    }
                    8 => {
                        let order = family.matching_order(attrs(a.u32(0), a.u32(1), a.u32(2))?);
                        let list = c.family_set(*index)?.select(&order)?;
                        self.canvas_output(
                            host,
                            a[3],
                            Canvas::List {
                                family: value.clone(),
                                list,
                            },
                        )
                    }
                    _ => Err(NOT_IMPLEMENTED),
                }
            }
            Canvas::List { family, list } => match slot {
                3 if matches!(family.as_ref(), Canvas::Collection(_)) => {
                    self.canvas_reference(host, a[0], family)
                }
                3 => self.font_call(host, family, 3, a),
                9 => self.canvas_output(host, a[0], Canvas::Set(list.clone())),
                4 => Ok(list.len() as u64),
                6 => Ok(if (a.u32(0) as usize) < list.len() {
                    2
                } else {
                    0
                }),
                5 | 7 | 8 => {
                    let font = list.font(a.u32(0) as usize)?;
                    let value = if slot == 8 {
                        Canvas::Reference(font.face.clone())
                    } else {
                        Canvas::Font {
                            family: family.clone(),
                            font: font.clone(),
                        }
                    };
                    self.canvas_output(host, a[1], value)
                }
                _ => Err(NOT_IMPLEMENTED),
            },
            Canvas::Strings(strings) => match slot {
                3 => Ok(strings.entries().len() as u64),
                4 => {
                    let locale = name(host, a[0])?;
                    found(host, a, strings.find_locale(&locale))
                }
                5 | 7 => memory::bytes(
                    host,
                    a[1],
                    &(strings.length(a.u32(0) as usize, slot == 5)? as u32).to_le_bytes(),
                ),
                6 | 8 => string(
                    host,
                    a[1],
                    a.u32(2),
                    strings.string(a.u32(0) as usize, slot == 6)?,
                ),
                _ => Err(NOT_IMPLEMENTED),
            },
            Canvas::Font { family, font } => match slot {
                3 => self.canvas_reference(host, a[0], family),
                4 => Ok(font.attributes.weight.into()),
                5 => Ok(font.attributes.stretch.into()),
                6 => Ok(font.attributes.style as u64),
                7 => Ok(font.face.extended_metrics().symbol.into()),
                8 => self.canvas_output(host, a[0], Canvas::Strings(font.face_names()?)),
                9 => self.optional_strings(host, a[1], a[2], font.informational_strings(a.u32(0))?),
                10 => Ok(font.face.simulations().into()),
                11 | 14 => metrics(host, a[0], &font.face, slot == 14, Default::default()),
                15 => memory::bytes(host, a[0], &font.face.extended_metrics().panose),
                16 => ranges(host, a, &font.face),
                17 => Ok(font.face.metrics().is_monospace.into()),
                18 => Ok(font.face.is_color_font().into()),
                12 => {
                    let present =
                        char::from_u32(a.u32(0)).is_some_and(|c| font.face.glyph_index(c) != 0);
                    memory::bytes(host, a[1], &u32::from(present).to_le_bytes())
                }
                13 | 19 => self.canvas_output(host, a[0], Canvas::Face(font.face.clone())),
                20 => Ok(self
                    .face_of(host, a[0], I::WriteFont)
                    .is_ok_and(|other| other.same_instance(&font.face))
                    .into()),
                21 => self.canvas_output(host, a[0], Canvas::Reference(font.face.clone())),
                22 => Ok(char::from_u32(a.u32(0))
                    .is_some_and(|c| font.face.glyph_index(c) != 0)
                    .into()),
                23 => Ok(2),
                _ => Err(NOT_IMPLEMENTED),
            },
            Canvas::Face(face) => match slot {
                3 => Ok(files::face_type(face).into()),
                15 | 27 | 34 | 44 => self.recommended_mode(host, face, slot, a),
                5 => Ok(face.index().into()),
                6 => Ok(face.simulations().into()),
                7 => Ok(face.extended_metrics().symbol.into()),
                8 | 18 => metrics(host, a[0], face, slot == 18, Default::default()),
                16 | 19 => {
                    let grid = grid(host, face, a, false)?;
                    metrics(host, a[3], face, slot == 19, grid)
                }
                20 => memory::bytes(
                    host,
                    a[0],
                    face.extended_metrics()
                        .caret
                        .map(i16::to_le_bytes)
                        .as_flattened(),
                ),
                10 | 17 => glyph_metrics(host, a, face, slot == 17),
                9 => Ok(face.metrics().glyph_count.into()),
                11 => {
                    let n = a.u32(1) as usize;
                    if n == 0 {
                        return Ok(0);
                    }
                    let mut bytes = memory::read_vec(
                        host,
                        a[0],
                        n.checked_mul(4).ok_or(Error::INVALID_ARGUMENT)?,
                    )?;
                    for i in 0..n {
                        let code = memory::at_u32(&bytes, i * 4);
                        let id = char::from_u32(code).map_or(0, |c| face.glyph_index(c));
                        bytes[i * 2..][..2].copy_from_slice(&id.to_le_bytes());
                    }
                    memory::bytes(host, a[2], &bytes[..n * 2])
                }
                21 => ranges(host, a, face),
                22 => Ok(face.metrics().is_monospace.into()),
                23 | 24 => {
                    let (grid, count, input, out, vertical) = if slot == 24 {
                        (
                            grid(host, face, a, a[3] != 0)?,
                            a.u32(5),
                            a[6],
                            a[7],
                            a[4] != 0,
                        )
                    } else {
                        (Default::default(), a.u32(0), a[1], a[2], a[3] != 0)
                    };
                    if count == 0 {
                        return Ok(0);
                    }
                    memory::validate_output(
                        host,
                        out,
                        (count as usize)
                            .checked_mul(4)
                            .ok_or(Error::OUT_OF_MEMORY)?,
                    )?;
                    let ids = layout::utf16(host, input, count)?;
                    let mut values = Vec::new();
                    values
                        .try_reserve_exact(ids.len())
                        .map_err(|_| Error::OUT_OF_MEMORY)?;
                    values.resize(ids.len(), 0.);
                    if vertical {
                        face.vertical_advances(&ids, &mut values)?
                    } else {
                        face.design_advances(&ids, &mut values)?
                    }
                    let bytes: Vec<_> = values
                        .into_iter()
                        .map(|v| grid.fit(v, vertical).to_le_bytes())
                        .collect();
                    memory::bytes(host, out, bytes.as_flattened())
                }
                25 => {
                    let count = a.u32(0) as usize;
                    if count == 0 {
                        return Ok(0);
                    }
                    memory::validate_output(
                        host,
                        a[2],
                        count.checked_mul(4).ok_or(Error::OUT_OF_MEMORY)?,
                    )?;
                    let mut out = Vec::new();
                    out.try_reserve_exact(count)
                        .map_err(|_| Error::OUT_OF_MEMORY)?;
                    out.resize(count, 0i32);
                    if a[1] != 0 {
                        let ids = layout::utf16(host, a[1], a.u32(0))?;
                        face.kerning_pair_adjustments(&ids, &mut out)?;
                    }
                    let bytes: Vec<_> = out.into_iter().map(i32::to_le_bytes).collect();
                    memory::bytes(host, a[2], bytes.as_flattened())?;
                    if a[1] == 0 {
                        return Err(Error::INVALID_ARGUMENT);
                    }
                    Ok(0)
                }
                26 => Ok(face.has_kerning_pairs().into()),
                28 => {
                    let n = a.u32(0);
                    if n == 0 {
                        return Ok(0);
                    }
                    memory::validate_output(
                        host,
                        a[2],
                        (n as usize).checked_mul(2).ok_or(Error::OUT_OF_MEMORY)?,
                    )?;
                    let ids = layout::utf16(host, a[1], n)?;
                    let mut out = Vec::new();
                    out.try_reserve_exact(ids.len())
                        .map_err(|_| Error::OUT_OF_MEMORY)?;
                    out.resize(ids.len(), 0u16);
                    face.vertical_glyph_variants(&ids, &mut out)?;
                    let bytes: Vec<_> = out.into_iter().map(u16::to_le_bytes).collect();
                    memory::bytes(host, a[2], bytes.as_flattened())
                }
                29 => Ok(face.has_vertical_glyph_variants().into()),
                35 => self.canvas_output(host, a[0], Canvas::Reference(face.clone())),
                36 => memory::bytes(host, a[0], &face.extended_metrics().panose),
                37 => Ok(face.attributes().weight.into()),
                38 => Ok(face.attributes().stretch.into()),
                39 => Ok(face.attributes().style as u64),
                40 => self.canvas_output(host, a[0], Canvas::Strings(face.font()?.family_names)),
                41 => self.canvas_output(host, a[0], Canvas::Strings(face.font()?.face_names()?)),
                42 => self.optional_strings(
                    host,
                    a[1],
                    a[2],
                    face.font()?.informational_strings(a.u32(0))?,
                ),
                43 => Ok(char::from_u32(a.u32(0))
                    .is_some_and(|c| face.glyph_index(c) != 0)
                    .into()),
                45 | 46 => Ok(1),
                47 | 48 => {
                    sets::validate_units(host, a[0], a.u32(1))?;
                    memory::bytes(host, a[3], &1u32.to_le_bytes())
                }
                30 => Ok(face.is_color_font().into()),
                31 => Ok(face.palette_count().into()),
                32 => Ok(face.palette_entry_count().into()),
                33 => {
                    let entries = face.palette_entries(a.u32(0), a.u32(1), a.u32(2))?;
                    let bytes = entries
                        .iter()
                        .flatten()
                        .copied()
                        .flat_map(f32::to_le_bytes)
                        .collect::<Vec<_>>();
                    memory::bytes(host, a[3], &bytes)
                }
                _ => Err(NOT_IMPLEMENTED),
            },
            _ => Err(NOT_IMPLEMENTED),
        }
    }
}
