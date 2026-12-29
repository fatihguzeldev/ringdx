use super::*;
mod ellipsis;
mod objects;
pub(in super::super) use objects::Objects;
pub(super) use objects::Paint;
mod selection;
use dw::{Alignment, TextFormat, Wrapping};
pub(in super::super) use ellipsis::Ellipsis;
use fonts::{attrs, name, string};
use std::ops::Range;

pub(super) fn utf16(host: &impl Host, address: u64, count: u32) -> Result<Vec<u16>> {
    if count == 0 {
        return Ok(Vec::new());
    }
    let n = (count as usize)
        .checked_mul(2)
        .ok_or(Error::INVALID_ARGUMENT)?;
    Ok(memory::read_vec(host, address, n)?
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes(c.try_into().unwrap()))
        .collect())
}

pub(super) fn range(value: u64) -> Result<Range<usize>> {
    let first = value as u32;
    let end = first
        .checked_add((value >> 32) as u32)
        .ok_or(Error::INVALID_ARGUMENT)?;
    Ok(first as usize..end as usize)
}

fn wrapping(mode: Wrapping) -> u64 {
    match mode {
        Wrapping::Wrap => 0,
        Wrapping::NoWrap => 1,
        Wrapping::EmergencyBreak => 2,
        Wrapping::WholeWord => 3,
        Wrapping::Character => 4,
    }
}

fn paragraph(format: &mut TextFormat, slot: u32, value: u32) -> Result<()> {
    match slot {
        3 | 4 => {
            let alignment = match value {
                0 => Alignment::Leading,
                1 => Alignment::Trailing,
                2 => Alignment::Center,
                3 if slot == 3 => Alignment::Justified,
                _ => return Err(Error::INVALID_ARGUMENT),
            };
            if slot == 3 {
                format.alignment = alignment
            } else {
                format.paragraph_alignment = alignment
            }
        }
        5 => {
            format.wrapping = match value {
                0 => Wrapping::Wrap,
                1 => Wrapping::NoWrap,
                2 => Wrapping::EmergencyBreak,
                3 => Wrapping::WholeWord,
                4 => Wrapping::Character,
                _ => return Err(Error::INVALID_ARGUMENT),
            }
        }
        6 if value <= 1 => {
            format.rtl = value != 0;
            if format.vertical_flow.take().is_some() {
                format.bottom_to_top = false;
            }
        }
        6 if matches!(value, 2 | 3) => {
            format.rtl = false;
            format.bottom_to_top = value == 3;
            format
                .vertical_flow
                .get_or_insert(dw::VerticalFlow::RightToLeft);
        }
        7 if matches!(value, 2 | 3) => {
            if format.vertical_flow.is_none() {
                format.bottom_to_top = false;
                format.rtl = false;
            }
            format.vertical_flow = Some(if value == 2 {
                dw::VerticalFlow::LeftToRight
            } else {
                dw::VerticalFlow::RightToLeft
            })
        }
        7 if value <= 1 => {
            format.vertical_flow = None;
            format.bottom_to_top = value == 1;
        }
        8 => {
            let x = f32::from_bits(value);
            if !x.is_finite() || x <= 0. {
                return Err(Error::INVALID_ARGUMENT);
            }
            format.tab_stop = x;
        }
        _ => return Err(Error::INVALID_ARGUMENT),
    }
    Ok(())
}

fn hit_bytes(hit: &dw::Hit, origin: [f32; 2]) -> [[u8; 4]; 9] {
    [
        hit.range.start as u32,
        hit.range.len() as u32,
        (hit.left + origin[0]).to_bits(),
        (hit.top + origin[1]).to_bits(),
        hit.width.to_bits(),
        hit.height.to_bits(),
        hit.bidi_level.into(),
        u32::from(!hit.inline),
        u32::from(hit.trimmed),
    ]
    .map(u32::to_le_bytes)
}

fn counted<const N: usize>(
    host: &mut impl Host,
    output: u64,
    capacity: u32,
    count: u64,
    records: impl ExactSizeIterator<Item = [[u8; 4]; N]>,
) -> Result<u64> {
    let n = u32::try_from(records.len()).map_err(|_| Error::OUT_OF_MEMORY)?;
    if n > capacity || n == 0 {
        memory::bytes(host, count, &n.to_le_bytes())?;
        return if n == 0 {
            Ok(0)
        } else {
            Err(dw::Error::INSUFFICIENT_BUFFER.into())
        };
    }
    let len = (n as usize)
        .checked_mul(N * 4)
        .ok_or(Error::OUT_OF_MEMORY)?;
    memory::validate_output_pair(host, (output, len), (count, 4))?;
    let mut data = Vec::new();
    data.try_reserve_exact(n as usize)
        .map_err(|_| Error::OUT_OF_MEMORY)?;
    data.extend(records);
    host.publish(&[
        Write {
            address: output,
            value: Value::Bytes(data.as_flattened().as_flattened()),
        },
        Write {
            address: count,
            value: Value::Bytes(&n.to_le_bytes()),
        },
    ])?;
    Ok(0)
}

impl Canvas {
    pub(super) fn replace_format(&self, f: TextFormat) -> Result<()> {
        match self {
            Self::Format(state, _) => *state.borrow_mut() = f,
            Self::Layout(state, _) => {
                let bounds = state.borrow().bounds();
                Rc::make_mut(&mut state.borrow_mut()).reflow(&f, bounds)?;
            }
            _ => unreachable!(),
        }
        Ok(())
    }
    pub(super) fn refresh_layout(&self) -> Result<()> {
        if let Self::Layout(state, _) = self {
            let snapshot = state.borrow().clone();
            if let Some(next) = snapshot.refreshed()?
                && Rc::ptr_eq(&snapshot, &state.borrow())
            {
                *state.borrow_mut() = Rc::new(next);
            }
        }
        Ok(())
    }
    pub(super) fn format(&self) -> Result<TextFormat> {
        match self {
            Self::Format(f, _) => Ok(f.borrow().clone()),
            Self::Layout(l, _) => Ok(l.borrow().format().clone()),
            _ => Err(Error::INVALID_ARGUMENT),
        }
    }
}

impl Process {
    pub(super) fn create_text(
        &mut self,
        host: &mut impl Host,
        factory: &dw::Factory,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<u64> {
        match slot {
            15 | 54 => {
                let family = name(host, a[0])?;
                let (i, attributes, axes) = if slot == 54 {
                    let axes = axes::read(host, a[2], a.u32(3))?;
                    (
                        4,
                        dw::FontAttributes::default().with_axes(axes.iter().copied()),
                        axes,
                    )
                } else {
                    (5, attrs(a.u32(2), a.u32(4), a.u32(3))?, Rc::default())
                };
                let locale = name(host, a[i + 1])?;
                let em = f32::from_bits(a.u32(i));
                let mut format = if a[1] == 0 {
                    if let Some(fonts) = host.dwrite_system_fonts(false)? {
                        self.refresh_system_fonts(fonts)
                    }
                    let model = if slot == 54 {
                        dw::FamilyModel::Typographic
                    } else {
                        dw::FamilyModel::WeightStretchStyle
                    };
                    factory.text_format_for_model(model, &family, attributes, em, &locale)?
                } else {
                    let c = self.canvas_value(host, a[1], I::WriteFontCollection)?;
                    let Canvas::Collection(c) = c.as_ref() else {
                        return Err(Error::INVALID_ARGUMENT);
                    };
                    let face = c.face(&family, attributes)?;
                    TextFormat {
                        collection: c.clone(),
                        family: family.into(),
                        attributes,
                        ..TextFormat::new(face, em, &locale)?
                    }
                };
                format.style.font_axes = axes;
                self.canvas_output(
                    host,
                    a[i + 2],
                    Canvas::Format(Box::new(RefCell::new(format)), Default::default()),
                )
            }
            16 => self.canvas_output(host, a[0], Canvas::Typography(Default::default())),
            20 => {
                let format = self
                    .canvas_value(host, a[0], I::WriteTextFormat)?
                    .format()?;
                self.canvas_output(
                    host,
                    a[1],
                    Canvas::Ellipsis(Box::new(Ellipsis::new(factory, format)?)),
                )
            }
            18 | 19 => {
                let text = utf16(host, a[0], a.u32(1))?;
                let source = self.canvas_value(host, a[2], I::WriteTextFormat)?;
                let mut format = source.format()?;
                if slot == 19 {
                    let pixels_per_dip = f32::from_bits(a.u32(5));
                    let transform = if a[6] == 0 {
                        [1., 0., 0., 1.]
                    } else {
                        floats::<6>(host, a[6])?[..4].try_into().unwrap()
                    };
                    format.measuring_mode = if a.u32(7) != 0 {
                        dw::MeasuringMode::GdiNatural {
                            pixels_per_dip,
                            transform,
                        }
                    } else {
                        dw::MeasuringMode::GdiClassic {
                            pixels_per_dip,
                            transform,
                        }
                    };
                }
                let layout = factory.text_layout(
                    &text,
                    &format,
                    f32::from_bits(a.u32(3)),
                    f32::from_bits(a.u32(4)),
                )?;
                self.layout_output(host, a[if slot == 18 { 5 } else { 8 }], &source, layout)
            }
            _ => Err(NOT_IMPLEMENTED),
        }
    }

    fn format_call(
        &mut self,
        host: &mut impl Host,
        value: &Canvas,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<u64> {
        let mut f = value.format()?;
        match slot {
            3..=8 | 10 | 36 | 28 | 30 | 32 | 34 => {
                match slot {
                    10 | 36 => {
                        let [method, height, baseline, leading, gap] = if slot == 10 {
                            [a.u32(0), a.u32(1), a.u32(2), 0, 0]
                        } else {
                            words(host, a[0])?
                        };
                        let [height, baseline, leading] =
                            [height, baseline, leading].map(f32::from_bits);
                        if !(0. ..=1.).contains(&leading) {
                            return Err(Error::INVALID_ARGUMENT);
                        }
                        f.leading_before = leading;
                        f.font_line_gap_usage = match gap {
                            0 => dw::FontLineGapUsage::Default,
                            1 => dw::FontLineGapUsage::Disabled,
                            2 => dw::FontLineGapUsage::Enabled,
                            _ => return Err(Error::INVALID_ARGUMENT),
                        };
                        f.line_spacing = match method {
                            0 => dw::LineSpacing::Default,
                            1 => dw::LineSpacing::Uniform { height, baseline },
                            2 => dw::LineSpacing::Proportional { height, baseline },
                            _ => return Err(Error::INVALID_ARGUMENT),
                        };
                        f.line_spacing.validate()?;
                    }
                    28 | 32 if a.u32(0) > 1 => return Err(Error::INVALID_ARGUMENT),
                    28 => f.stacked = a.u32(0) != 0,
                    30 => f.last_line_wrapping = a.u32(0) != 0,
                    34 => {
                        f.fallback = (a[0] != 0).then(|| self.fallback(host, a[0])).transpose()?
                    }
                    32 => f.optical_alignment = a.u32(0) != 0,
                    _ => paragraph(&mut f, slot, a.u32(0))?,
                }
                value.replace_format(f)?;
                Ok(0)
            }
            29 => Ok(f.stacked.into()),
            31 => Ok(f.last_line_wrapping.into()),
            33 => Ok(f.optical_alignment.into()),
            35 => self.output_optional(
                host,
                a[0],
                f.fallback
                    .map(|fallback| Object::Canvas(Rc::new(Canvas::Fallback(fallback)))),
                I::WriteFontFallback,
            ),
            11 => Ok(f.alignment as u64),
            12 => Ok(f.paragraph_alignment as u64),
            13 => Ok(wrapping(f.wrapping)),
            14 => Ok(if f.vertical_flow.is_some() {
                2 + u64::from(f.bottom_to_top)
            } else {
                f.rtl.into()
            }),
            15 => Ok(match f.vertical_flow {
                None => f.bottom_to_top.into(),
                Some(dw::VerticalFlow::LeftToRight) => 2,
                Some(dw::VerticalFlow::RightToLeft) => 3,
            }),
            16 => Ok(f.tab_stop.to_bits().into()),
            18 | 37 => {
                let (method, height, baseline) = match f.line_spacing {
                    dw::LineSpacing::Default => (0u32, 0., 0.),
                    dw::LineSpacing::Uniform { height, baseline } => (1, height, baseline),
                    dw::LineSpacing::Proportional { height, baseline } => (2, height, baseline),
                };
                if slot == 37 {
                    return memory::bytes(
                        host,
                        a[0],
                        [
                            method,
                            height.to_bits(),
                            baseline.to_bits(),
                            f.leading_before.to_bits(),
                            f.font_line_gap_usage as u32,
                        ]
                        .map(u32::to_le_bytes)
                        .as_flattened(),
                    );
                }
                analysis::publish(
                    host,
                    [
                        (a[0], &method.to_le_bytes()),
                        (a[1], &height.to_le_bytes()),
                        (a[2], &baseline.to_le_bytes()),
                    ],
                )
            }
            19 => self.canvas_output(host, a[0], Canvas::Collection(f.collection)),
            20 => Ok(f.family.encode_utf16().count() as u64),
            21 => string(host, a[0], a.u32(1), &f.family),
            22 => Ok(f.attributes.weight.into()),
            23 => Ok(f.attributes.style as u64),
            24 => Ok(f.attributes.stretch.into()),
            25 => Ok(f.style.em_size.to_bits().into()),
            26 => Ok(f.style.locale.encode_utf16().count() as u64),
            27 => string(host, a[0], a.u32(1), &f.style.locale),
            _ => Err(NOT_IMPLEMENTED),
        }
    }

    pub(super) fn layout_call(
        &mut self,
        host: &mut impl Host,
        value: &Canvas,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<u64> {
        if let Canvas::Typography(typography) = value {
            return match slot {
                3 => {
                    typography
                        .borrow_mut()
                        .add(a.u32(0).to_le_bytes(), (a[0] >> 32) as u32);
                    Ok(0)
                }
                4 => Ok(typography.borrow().features().len() as u64),
                5 => {
                    let t = typography.borrow();
                    let (tag, param) = t
                        .features()
                        .get(a.u32(0) as usize)
                        .ok_or(Error::INVALID_ARGUMENT)?;
                    memory::bytes(host, a[1], [*tag, param.to_le_bytes()].as_flattened())
                }
                _ => Err(NOT_IMPLEMENTED),
            };
        }
        if slot >= 84 || (slot >= 38 && matches!(value, Canvas::Format(..))) {
            return axes::text(host, value, slot, a);
        }
        if matches!(slot, 9 | 17) {
            return self.trimming(host, value, slot, a);
        }
        if matches!(slot, 38 | 39 | 53 | 54) {
            return self.range_object(host, value, slot, a);
        }
        if matches!(slot, 81 | 82) {
            return self.format_call(host, value, slot - 45, a);
        }
        if matches!(slot, 72..=79) && matches!(value, Canvas::Layout(..)) {
            return self.format_call(host, value, slot - 44, a);
        }
        if slot < 28 || matches!(value, Canvas::Format(..)) {
            return self.format_call(host, value, slot, a);
        }
        let Canvas::Layout(state, _) = value else {
            return Err(Error::INVALID_ARGUMENT);
        };
        if matches!(slot, 30..=34) {
            return self.set_layout_font(host, state, slot, a);
        }
        if slot == 80 {
            let mut next = state.borrow().as_ref().clone();
            next.invalidate_layout(|id| {
                let callback = value.objects().borrow().metrics_source(id);
                callback
                    .map(|source| source.inline_metrics().map_err(|e| dw::Error(e.0)))
                    .transpose()
            })?;
            *state.borrow_mut() = Rc::new(next);
            return Ok(0);
        }
        if slot == 67 {
            Rc::make_mut(&mut state.borrow_mut()).set_pair_kerning(range(a[1])?, a.u32(0) != 0)?;
            return Ok(0);
        }
        if slot == 69 {
            let [leading, trailing, minimum_advance] =
                [a.u32(0), a.u32(1), a.u32(2)].map(f32::from_bits);
            Rc::make_mut(&mut state.borrow_mut()).set_character_spacing(
                range(a[3])?,
                dw::CharacterSpacing {
                    leading,
                    trailing,
                    minimum_advance,
                },
            )?;
            return Ok(0);
        }
        if matches!(slot, 28 | 29) {
            let mut state = state.borrow_mut();
            let mut bounds = state.bounds();
            bounds[(slot - 28) as usize] = f32::from_bits(a.u32(0));
            let format = state.format().clone();
            Rc::make_mut(&mut state).reflow(&format, bounds)?;
            return Ok(0);
        }
        if matches!(slot, 35..=37 | 40 | 41) {
            let range = range(a[1])?;
            let locale = if slot == 41 {
                Some(Rc::<str>::from(name(host, a[0])?))
            } else {
                None
            };
            let typography = if slot == 40 && a[0] != 0 {
                let t = self.canvas_value(host, a[0], I::WriteTypography)?;
                let Canvas::Typography(t) = t.as_ref() else {
                    return Err(Error::INVALID_ARGUMENT);
                };
                Some(t.borrow().clone())
            } else {
                None
            };
            Rc::make_mut(&mut state.borrow_mut()).edit_style(range, |old| {
                let mut style = old.clone();
                match slot {
                    35 => style.em_size = f32::from_bits(a.u32(0)),
                    36 => style.underline = a.u32(0) != 0,
                    37 => style.strikethrough = a.u32(0) != 0,
                    40 => style.typography = typography.clone().unwrap_or_default(),
                    41 => style.locale = locale.clone().unwrap(),
                    _ => unreachable!(),
                }
                Rc::new(style)
            })?;
            return Ok(0);
        }
        let layout = state.borrow().clone();
        let [width, height] = layout.bounds();
        match slot {
            42 => Ok(width.to_bits().into()),
            43 => Ok(height.to_bits().into()),
            44..=49 | 55 | 57 => self.layout_selection(host, &layout, slot, a),
            50..=52 | 56 | 68 => {
                let (style, range) = layout.style_at(a.u32(0) as usize)?;
                let v = match slot {
                    50 => style.em_size.to_bits(),
                    51 => u32::from(style.underline),
                    52 => u32::from(style.strikethrough),
                    68 => u32::from(style.typography.pair_kerning()),
                    _ => style.locale.encode_utf16().count() as u32,
                };
                if a[2] == 0 {
                    return memory::bytes(host, a[1], &v.to_le_bytes());
                }
                let span = [range.start as u32, range.len() as u32].map(u32::to_le_bytes);
                memory::validate_output_pair(host, (a[1], 4), (a[2], 8))?;
                host.publish(&[
                    Write {
                        address: a[1],
                        value: Value::Bytes(&v.to_le_bytes()),
                    },
                    Write {
                        address: a[2],
                        value: Value::Bytes(span.as_flattened()),
                    },
                ])?;
                Ok(0)
            }
            58 => {
                if a[1] == 0 {
                    return Err(POINTER);
                }
                let mut sink = host.dwrite_renderer(a[0], a[1])?;
                layout.draw(
                    [f32::from_bits(a.u32(2)), f32::from_bits(a.u32(3))],
                    &mut *sink,
                )?;
                Ok(0)
            }
            59 | 83 => {
                let records = layout.lines().map(|l| {
                    [
                        l.range.len() as u32,
                        l.trailing_whitespace_length as u32,
                        l.newline_length as u32,
                        l.height.to_bits(),
                        l.baseline.to_bits(),
                        u32::from(l.trimmed),
                        l.leading_before.to_bits(),
                        l.leading_after.to_bits(),
                    ]
                    .map(u32::to_le_bytes)
                });
                if slot == 83 {
                    counted(host, a[0], a.u32(1), a[2], records)
                } else {
                    counted::<6>(
                        host,
                        a[0],
                        a.u32(1),
                        a[2],
                        records.map(|record| std::array::from_fn(|i| record[i])),
                    )
                }
            }
            70 => {
                let (spacing, range) = layout.character_spacing(a.u32(0) as usize)?;
                let values = [spacing.leading, spacing.trailing, spacing.minimum_advance]
                    .map(f32::to_le_bytes);
                if a[4] == 0 {
                    return analysis::publish(
                        host,
                        [(a[1], &values[0]), (a[2], &values[1]), (a[3], &values[2])],
                    );
                }
                let range = [range.start as u32, range.len() as u32].map(u32::to_le_bytes);
                analysis::publish(
                    host,
                    [
                        (a[1], &values[0]),
                        (a[2], &values[1]),
                        (a[3], &values[2]),
                        (a[4], range.as_flattened()),
                    ],
                )
            }
            60 | 71 => {
                let m = layout.metrics();
                let left = layout
                    .lines()
                    .map(|l| l.left)
                    .reduce(f32::min)
                    .unwrap_or(0.);
                let top = layout.lines().map(|l| l.top).reduce(f32::min).unwrap_or(0.);
                let mut trailing = m.height;
                let (left, top) = match layout.format().vertical_flow {
                    None => (left, top),
                    Some(flow) => {
                        trailing = layout
                            .lines()
                            .map(|l| l.width_including_trailing_whitespace)
                            .fold(0., f32::max);
                        (
                            if flow == dw::VerticalFlow::RightToLeft {
                                width - top - m.width
                            } else {
                                top
                            },
                            left,
                        )
                    }
                };
                let fields = [
                    left.to_bits(),
                    top.to_bits(),
                    m.width.to_bits(),
                    m.width_including_trailing_whitespace.to_bits(),
                    m.height.to_bits(),
                    width.to_bits(),
                    height.to_bits(),
                    layout.max_bidi_depth(),
                    m.line_count as u32,
                    trailing.to_bits(),
                ]
                .map(u32::to_le_bytes);
                memory::bytes(
                    host,
                    a[0],
                    fields[..if slot == 71 { 10 } else { 9 }].as_flattened(),
                )
            }
            61 => {
                let m = layout.overhang_metrics()?;
                memory::bytes(
                    host,
                    a[0],
                    [m.left, m.top, m.right, m.bottom]
                        .map(f32::to_le_bytes)
                        .as_flattened(),
                )
            }
            62 => {
                let mut clusters = Vec::new();
                for c in layout.clusters() {
                    let length = u16::try_from(c.length).map_err(|_| Error::INVALID_ARGUMENT)?;
                    let flags = u16::from(c.wrap_after)
                        | u16::from(c.whitespace) << 1
                        | u16::from(c.newline) << 2
                        | u16::from(c.soft_hyphen) << 3
                        | u16::from(c.rtl) << 4;
                    clusters.push([
                        c.width.to_le_bytes(),
                        (u32::from(length) | (u32::from(flags) << 16)).to_le_bytes(),
                    ]);
                }
                counted(host, a[0], a.u32(1), a[2], clusters.into_iter())
            }
            63 => memory::bytes(host, a[0], &layout.minimum_width().to_le_bytes()),
            64 | 65 => {
                let (hit, values) = if slot == 64 {
                    let (hit, trailing, inside) = layout
                        .hit_test_point([f32::from_bits(a.u32(0)), f32::from_bits(a.u32(1))])?;
                    (hit, [u32::from(trailing), u32::from(inside)])
                } else {
                    let (point, hit) =
                        layout.hit_test_position(a.u32(0) as usize, a.u32(1) != 0)?;
                    (hit, point.map(f32::to_bits))
                };
                let bytes = hit_bytes(&hit, [0.; 2]);
                analysis::publish(
                    host,
                    [
                        (a[2], &values[0].to_le_bytes()),
                        (a[3], &values[1].to_le_bytes()),
                        (a[4], bytes.as_flattened()),
                    ],
                )
            }
            66 => {
                let start = a.u32(0);
                let end = start.checked_add(a.u32(1)).ok_or(Error::INVALID_ARGUMENT)?;
                let hits = layout.hit_test_range(start as usize..end as usize)?;
                let origin = [f32::from_bits(a.u32(2)), f32::from_bits(a.u32(3))];
                counted(
                    host,
                    a[4],
                    a.u32(5),
                    a[6],
                    hits.iter().map(|h| hit_bytes(h, origin)),
                )
            }
            _ => Err(NOT_IMPLEMENTED),
        }
    }
}
