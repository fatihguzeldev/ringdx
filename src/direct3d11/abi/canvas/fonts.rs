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
    let n = value.encode_utf16().count();
    if n >= count as usize {
        return Err(dw::Error::INSUFFICIENT_BUFFER.into());
    }
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact((n + 1) * 2)
        .map_err(|_| Error::OUT_OF_MEMORY)?;
    bytes.extend(value.encode_utf16().chain([0]).flat_map(u16::to_le_bytes));
    memory::bytes(host, address, &bytes)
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

fn metrics(host: &mut impl Host, address: u64, face: &dw::FontFace) -> Result<u64> {
    let m = face.metrics();
    let u = m.underline.unwrap_or_default();
    let s = m.strikeout.unwrap_or_default();
    let signed = |v: f32| v.round() as i16 as u16;
    let fields = [
        m.units_per_em,
        m.ascent as u16,
        (-m.descent) as u16,
        signed(m.leading),
        m.cap_height.unwrap_or_default() as u16,
        m.x_height.unwrap_or_default() as u16,
        signed(u.offset),
        u.thickness as u16,
        signed(s.offset),
        s.thickness as u16,
    ];
    memory::bytes(host, address, fields.map(u16::to_le_bytes).as_flattened())
}

fn found(host: &mut impl Host, a: Arguments<'_>, result: Option<usize>) -> Result<u64> {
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

impl Process {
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
                4 => {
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
                    for (index, family) in c.families().iter().enumerate() {
                        if let Some(font) = family
                            .fonts()
                            .iter()
                            .find(|font| font.face.same_object(face))
                        {
                            let family = Rc::new(Canvas::Family {
                                collection: value.clone(),
                                index,
                            });
                            return self.canvas_output(
                                host,
                                a[1],
                                Canvas::Font {
                                    family,
                                    font: font.clone(),
                                },
                            );
                        }
                    }
                    Err(dw::Error::NO_FONT.into())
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
                    5 | 7 => {
                        let (font, out) = if slot == 5 {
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
                    8 => {
                        let list = family
                            .matching_fonts(attrs(a.u32(0), a.u32(1), a.u32(2))?)
                            .into_iter()
                            .cloned()
                            .collect();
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
                3 => self.font_call(host, family, 3, a),
                4 => Ok(list.len() as u64),
                5 => {
                    let font = list
                        .get(a.u32(0) as usize)
                        .ok_or(Error::INVALID_ARGUMENT)?
                        .clone();
                    self.canvas_output(
                        host,
                        a[1],
                        Canvas::Font {
                            family: family.clone(),
                            font,
                        },
                    )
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
                10 => Ok(0),
                11 => metrics(host, a[0], &font.face),
                12 => {
                    let present =
                        char::from_u32(a.u32(0)).is_some_and(|c| font.face.glyph_index(c) != 0);
                    memory::bytes(host, a[1], &u32::from(present).to_le_bytes())
                }
                13 => self.canvas_output(host, a[0], Canvas::Face(font.face.clone())),
                _ => Err(NOT_IMPLEMENTED),
            },
            Canvas::Face(face) => match slot {
                3 => Ok(match face.format() {
                    dw::OutlineGlyphFormat::Cff | dw::OutlineGlyphFormat::Cff2 => 0,
                    _ => 1,
                }),
                5 => Ok(face.index().into()),
                6 => Ok(0),
                8 => metrics(host, a[0], face),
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
                21 => {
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
                22 => Ok(face.metrics().is_monospace.into()),
                23 => {
                    let ids = layout::utf16(host, a[1], a.u32(0))?;
                    let mut values = vec![0.; ids.len()];
                    if a.u32(3) != 0 {
                        face.vertical_advances(&ids, &mut values)?;
                    } else {
                        face.design_advances(&ids, &mut values)?;
                    }
                    let bytes = values
                        .iter()
                        .flat_map(|f| (f.round() as i32).to_le_bytes())
                        .collect::<Vec<_>>();
                    memory::bytes(host, a[2], &bytes)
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
