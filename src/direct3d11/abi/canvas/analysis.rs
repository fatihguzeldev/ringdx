//! Marshal DirectWrite shaping buffers as one transaction. No guest addresses
//! are retained by the shaper, the glyph-run analysis or the renderer.
use super::super::InterfaceRef;
use super::*;
mod extended;
mod justification;
mod numbers;
mod source;

fn binary_u16(words: impl IntoIterator<Item = u16>) -> Vec<u8> {
    words.into_iter().flat_map(u16::to_le_bytes).collect()
}

pub(super) fn publish<const N: usize>(
    host: &mut impl Host,
    items: [(u64, &[u8]); N],
) -> Result<u64> {
    for (i, &(address, data)) in items.iter().enumerate() {
        if data.is_empty() {
            continue;
        }
        memory::validate_output(host, address, data.len())?;
        for &(other, bytes) in &items[..i] {
            if bytes.is_empty() {
                continue;
            }
            let overlaps = if address < other {
                other - address < data.len() as u64
            } else {
                address - other < bytes.len() as u64
            };
            if overlaps {
                return Err(Error::INVALID_ARGUMENT);
            }
        }
    }
    let mut items = items;
    let mut count = 0;
    for i in 0..N {
        if !items[i].1.is_empty() {
            items[count] = items[i];
            count += 1;
        }
    }
    let writes = items.map(|(address, data)| Write {
        address,
        value: Value::Bytes(data),
    });
    host.publish(&writes[..count])?;
    Ok(0)
}

fn features(host: &impl Host, address: u64) -> Result<dw::Typography> {
    let mut settings = dw::Typography::default();
    if address == 0 {
        return Ok(settings);
    }
    let size = memory::pointer_bytes(host);
    let header = memory::read_vec(host, address, size + 4)?;
    let pointer = memory::at_pointer(host, &header, 0);
    let count = memory::at_u32(&header, size) as usize;
    if count > 65536 {
        return Err(Error::INVALID_ARGUMENT);
    }
    if count != 0 {
        for feature in memory::read_vec(host, pointer, count * 8)?.chunks_exact(8) {
            settings.add(feature[..4].try_into().unwrap(), memory::at_u32(feature, 4));
        }
    }
    Ok(settings)
}

fn placements(host: &impl Host, a: Arguments<'_>, gdi: bool) -> Result<dw::MeasuringMode> {
    if !gdi {
        return Ok(dw::MeasuringMode::Natural);
    }
    let pixels_per_dip = f32::from_bits(a.u32(9));
    let transform = if a[10] == 0 {
        [1., 0., 0., 1.]
    } else {
        floats::<6>(host, a[10])?[..4].try_into().unwrap()
    };
    Ok(if a[11] != 0 {
        dw::MeasuringMode::GdiNatural {
            pixels_per_dip,
            transform,
        }
    } else {
        dw::MeasuringMode::GdiClassic {
            pixels_per_dip,
            transform,
        }
    })
}

impl Process {
    pub(super) fn font_face(
        &self,
        host: &impl Host,
        address: u64,
    ) -> Result<(dw::FontFace, InterfaceRef)> {
        let (Object::Canvas(object), reference) =
            self.get_with_reference(host, address, I::WriteFontFace)?
        else {
            return Err(Error::INVALID_ARGUMENT);
        };
        let Canvas::Face(face) = object.as_ref() else {
            return Err(Error::INVALID_ARGUMENT);
        };
        Ok((face.clone(), reference))
    }

    pub(super) fn shape_call(
        &self,
        host: &mut impl Host,
        analyzer: &dw::TextAnalyzer,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<u64> {
        if matches!(slot, 3..=6 | 12) {
            return source::analyze(self, host, slot, a);
        }
        if matches!(slot, 16..=18) {
            return self.justify_call(host, analyzer, slot, a);
        }
        if slot >= 10 {
            return self.extended_analysis(host, slot, a);
        }
        let glyphs = slot == 7;
        if !matches!(slot, 7..=9) {
            return Err(NOT_IMPLEMENTED);
        }
        let len = a.u32(if glyphs { 1 } else { 3 });
        if len > 65535 {
            return Err(dw::Error::INSUFFICIENT_BUFFER.into());
        }
        if len == 0 {
            return if glyphs {
                memory::bytes(host, a[16], &0u32.to_le_bytes())
            } else {
                Ok(0)
            };
        }
        let mut text = layout::utf16(host, a[0], len)?;
        let (face, _) = self.font_face(host, a[if glyphs { 2 } else { 7 }])?;
        let em_size = if glyphs { 1. } else { f32::from_bits(a.u32(8)) };
        let mode = placements(host, a, slot == 9)?;
        let axis = match slot {
            7 => 3,
            8 => 9,
            _ => 12,
        };
        let upright = a[axis] != 0;
        let rtl = a[axis + 1] != 0;
        let analysis =
            source::script_analysis(u64::from_le_bytes(memory::read(host, a[axis + 2])?))?;
        let locale = if a[axis + 3] == 0 {
            "und".into()
        } else {
            fonts::name(host, a[axis + 3])?
        };
        let labels = if glyphs && a[7] != 0 {
            Some(self.substitute_digits(host, a[7], &mut text, rtl)?)
        } else {
            if !glyphs {
                numbers::restore(host, a[2], &mut text)?;
            }
            None
        };
        let f = if glyphs { 8 } else { axis + 4 };
        let count = a.u32(f + 2);
        if count > len {
            return Err(Error::INVALID_ARGUMENT);
        }
        let mut ranges = Vec::new();
        if count == 0 {
            ranges.push((text.len(), 0))
        } else {
            let lengths = memory::read_vec(host, a[f + 1], count as usize * 4)?;
            for (i, ptr) in memory::pointers(host, a[f], count)?.enumerate() {
                ranges.push((memory::at_u32(&lengths, i * 4) as usize, ptr?));
            }
        }
        let mut ids = Vec::new();
        let mut positions = Vec::new();
        let mut props = Vec::new();
        let mut clusters = Vec::new();
        for (n, ptr) in ranges {
            let start = clusters.len();
            let end = n.checked_add(start).ok_or(Error::INVALID_ARGUMENT)?;
            let piece = text.get(start..end).ok_or(Error::INVALID_ARGUMENT)?;
            if piece.is_empty()
                || end < text.len()
                    && (0xd800..=0xdbff).contains(&text[end - 1])
                    && (0xdc00..=0xdfff).contains(&text[end])
            {
                return Err(Error::INVALID_ARGUMENT);
            }
            let typography = features(host, ptr)?;
            let script = if matches!(
                analysis,
                dw::Script::Common | dw::Script::Unknown | dw::Script::Inherited
            ) {
                dw::analyze_text(piece, rtl)
                    .first()
                    .ok_or(Error::INVALID_ARGUMENT)?
                    .script
            } else {
                analysis
            };
            let options = dw::RunOptions {
                locale: &locale,
                script,
                bidi_level: rtl.into(),
                em_size,
                typography: &typography,
                measuring_mode: mode,
            };
            let shaped = if upright {
                analyzer.shape_vertical(&face, piece, options)
            } else {
                analyzer.shape(&face, piece, options)
            }?;
            if shaped.run.glyphs.len() > 65535 - ids.len() {
                return Err(dw::Error::INSUFFICIENT_BUFFER.into());
            }
            clusters.extend(
                shaped
                    .cluster_map
                    .iter()
                    .map(|v| ids.len() as u16 + *v as u16),
            );
            ids.extend(shaped.run.glyphs.iter().map(|g| g.id));
            props.extend(shaped.properties.iter().map(|p| {
                p.justification as u16
                    | u16::from(p.cluster_start) << 4
                    | u16::from(p.diacritic) << 5
                    | u16::from(p.zero_width) << 6
            }));
            positions.extend(shaped.run.glyphs);
        }
        if clusters.len() != text.len() {
            return Err(Error::INVALID_ARGUMENT);
        }
        if glyphs {
            let count = ids.len() as u32;
            if count > a.u32(11) {
                return Err(dw::Error::INSUFFICIENT_BUFFER.into());
            }
            let text_props = binary_u16((0..clusters.len()).map(|i| {
                let before = i == 0 || clusters[i] != clusters[i - 1];
                let after = i + 1 == clusters.len() || clusters[i] != clusters[i + 1];
                u16::from(before && after)
                    | u16::from(after) << 2
                    | labels.as_ref().map_or(0, |v| v[i])
            }));
            publish(
                host,
                [
                    (a[12], &binary_u16(clusters)),
                    (a[13], &text_props),
                    (a[14], &binary_u16(ids)),
                    (a[15], &binary_u16(props)),
                    (a[16], &count.to_le_bytes()),
                ],
            )
        } else {
            if ids.len() != a.u32(6) as usize
                || layout::utf16(host, a[1], len)? != clusters
                || layout::utf16(host, a[4], a.u32(6))? != ids
            {
                return Err(Error::INVALID_ARGUMENT);
            }
            host.validate_read(a[5], ids.len() * 2)?;
            extended::positions(host, &positions, a[f + 3], a[f + 4])
        }
    }

    pub(super) fn glyph_run(
        &self,
        host: &impl Host,
        address: u64,
    ) -> Result<(dw::GlyphRun, InterfaceRef)> {
        let p = memory::pointer_bytes(host);
        let header = memory::read_vec(host, address, 4 * p + 16)?;
        let ptr = |offset| memory::at_pointer(host, &header, offset);
        let word = |offset| memory::at_u32(&header, offset);
        let (face, reference) = self.font_face(host, ptr(0))?;
        let em_size = f32::from_bits(word(p));
        let n = word(p + 4);
        let sideways = word(4 * p + 8) != 0;
        let glyphs = Self::read_glyphs(
            host,
            &face,
            em_size,
            n,
            [ptr(p + 8), ptr(2 * p + 8), ptr(3 * p + 8)],
            sideways,
        )?;
        Ok((
            dw::GlyphRun {
                face,
                em_size,
                bidi_level: word(4 * p + 12)
                    .try_into()
                    .map_err(|_| Error::INVALID_ARGUMENT)?,
                sideways,
                glyphs,
            },
            reference,
        ))
    }
    fn read_glyphs(
        host: &impl Host,
        face: &dw::FontFace,
        em_size: f32,
        n: u32,
        [indices, advances_ptr, offsets_ptr]: [u64; 3],
        sideways: bool,
    ) -> Result<Vec<dw::Glyph>> {
        if !em_size.is_finite() || em_size <= 0. || n > 65535 {
            return Err(Error::INVALID_ARGUMENT);
        }
        let ids = layout::utf16(host, indices, n)?;
        let mut advances = vec![0.; n as usize];
        if advances_ptr == 0 {
            if sideways {
                face.vertical_advances(&ids, &mut advances)?;
            } else {
                face.design_advances(&ids, &mut advances)?;
            }
            let scale = em_size / face.metrics().units_per_em as f32;
            for v in &mut advances {
                *v *= scale;
            }
        } else if n != 0 {
            let bytes = memory::read_vec(host, advances_ptr, n as usize * 4)?;
            for (i, dst) in advances.iter_mut().enumerate() {
                *dst = f32::from_bits(memory::at_u32(&bytes, 4 * i));
            }
        }
        let offsets = (offsets_ptr != 0 && n != 0)
            .then(|| memory::read_vec(host, offsets_ptr, n as usize * 8))
            .transpose()?;
        let mut glyphs = Vec::with_capacity(ids.len());
        for (i, (id, advance)) in ids.into_iter().zip(advances).enumerate() {
            let offset =
                offsets
                    .as_ref()
                    .map_or_else(dw::GlyphOffset::default, |b| dw::GlyphOffset {
                        advance_offset: f32::from_bits(memory::at_u32(b, i * 8)),
                        ascender_offset: f32::from_bits(memory::at_u32(b, i * 8 + 4)),
                    });
            if id as u32 >= face.metrics().glyph_count
                || ![advance, offset.advance_offset, offset.ascender_offset]
                    .iter()
                    .all(|x| x.is_finite())
            {
                return Err(Error::INVALID_ARGUMENT);
            }
            glyphs.push(dw::Glyph {
                id,
                advance,
                offset,
            });
        }
        Ok(glyphs)
    }

    pub(super) fn glyph_outline(
        &self,
        host: &mut impl Host,
        face: &dw::FontFace,
        a: Arguments<'_>,
    ) -> Result<u64> {
        use dw::OutlineSegment::*;
        memory::span(host, a[7], memory::pointer_bytes(host))?;
        let em_size = f32::from_bits(a.u32(0));
        let sideways = a.u32(5) != 0;
        let glyphs =
            Self::read_glyphs(host, face, em_size, a.u32(4), [a[1], a[2], a[3]], sideways)?;
        let run = dw::GlyphRun {
            face: face.clone(),
            em_size,
            glyphs,
            sideways,
            bidi_level: u8::from(a.u32(6) != 0),
        };
        let outline = run.outline()?;
        let reference = match host.interface(a[7]) {
            Ok(r) => r,
            Err(POINTER) => {
                host.dwrite_glyph_outline(a[7], &outline)?;
                return Ok(0);
            }
            Err(error) => return Err(error),
        };
        if !reference.interface().derives(I::D2dSimplifiedGeometrySink) {
            return Err(NO_INTERFACE);
        }
        let Object::Canvas(value) = self.object(reference)? else {
            return Err(NO_INTERFACE);
        };
        let Canvas::Sink(sink, _) = value.as_ref() else {
            return Err(NO_INTERFACE);
        };
        let mut sink = sink.borrow_mut();
        sink.set_fill_mode(d2::geometry::FillMode::Winding);
        for segment in outline {
            match segment {
                Begin(p) => sink.begin_figure(p, true),
                Line(p) => sink.add_line(p),
                Cubic([a, b, end]) => sink.add_cubic(a, b, end),
                End => sink.end_figure(true),
            }
        }
        Ok(0)
    }

    pub(super) fn rendering_params(
        &mut self,
        host: &mut impl Host,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<u64> {
        let (p, out) = match slot {
            10 => (host.dwrite_rendering_params(None)?, a[0]),
            11 => (host.dwrite_rendering_params(Some(a[0]))?, a[1]),
            _ => {
                let level = if slot == 12 { 2 } else { 3 };
                let mut p = dw::RenderingParams::new(
                    f32::from_bits(a.u32(0)),
                    f32::from_bits(a.u32(1)),
                    f32::from_bits(a.u32(level)),
                )?;
                if slot != 12 {
                    p.grayscale_contrast = f32::from_bits(a.u32(2));
                }
                p.pixel_geometry = a.u32(level + 1);
                p.rendering_mode = a.u32(level + 2);
                if slot == 29 || slot == 32 {
                    p.grid_fit = a.u32(6);
                }
                (
                    p,
                    a[if slot == 29 || slot == 32 {
                        7
                    } else {
                        level + 3
                    }],
                )
            }
        };
        if p.rendering_mode == 7 && slot != 32 {
            return Err(Error::INVALID_ARGUMENT);
        }
        p.validate()?;
        self.canvas_output(host, out, Canvas::Params(p))
    }

    pub(super) fn run_analysis(
        &mut self,
        host: &mut impl Host,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<u64> {
        let (run, _) = self.glyph_run(host, a[0])?;
        let (dpi, transform_addr, mode, measuring, hinted, gray, base) = if slot == 30 || slot == 31
        {
            if !matches!(a.u32(4), 1 | 2) || a.u32(5) > 1 {
                return Err(Error::INVALID_ARGUMENT);
            }
            (
                1.,
                a[1],
                a.u32(2),
                a.u32(3),
                a.u32(4) == 2,
                a.u32(5) == 1,
                6,
            )
        } else {
            (
                f32::from_bits(a.u32(1)),
                a[2],
                a.u32(3),
                a.u32(4),
                matches!(a.u32(3), 2 | 3),
                false,
                5,
            )
        };
        let transform = if transform_addr == 0 {
            d2::Matrix::IDENTITY.0
        } else {
            floats(host, transform_addr)?
        };
        let mode = if slot == 31 && mode == 7 { 5 } else { mode };
        let texture = match mode {
            1 => dw::TextureType::Aliased,
            2..=5 if gray => dw::TextureType::Grayscale,
            2..=5 => dw::TextureType::ClearType,
            _ => return Err(Error::INVALID_ARGUMENT),
        };
        if measuring > 2 {
            return Err(Error::INVALID_ARGUMENT);
        }
        let settings = dw::RasterSettings {
            pixels_per_dip: dpi,
            transform,
            texture,
            hinted,
        };
        let analysis = run.analyze([a.u32(base), a.u32(base + 1)].map(f32::from_bits), settings)?;
        self.canvas_output(
            host,
            a[base + 2],
            Canvas::Analysis(analysis, texture, matches!(mode, 2 | 3)),
        )
    }
}

pub(super) fn alpha_texture(
    host: &mut impl Host,
    analysis: &dw::GlyphRunAnalysis,
    texture: dw::TextureType,
    slot: u32,
    a: Arguments<'_>,
) -> Result<u64> {
    if !matches!(slot, 3 | 4) {
        return Err(NOT_IMPLEMENTED);
    }
    let kind = match a.u32(0) {
        0 if texture == dw::TextureType::Grayscale => dw::TextureType::Grayscale,
        0 => dw::TextureType::Aliased,
        1 => dw::TextureType::ClearType,
        _ => return Err(Error::INVALID_ARGUMENT),
    };
    if slot == 3 {
        let rect = if kind == texture {
            analysis.bounds()
        } else {
            [0; 4]
        };
        return memory::bytes(host, a[1], rect.map(i32::to_le_bytes).as_flattened());
    }
    let rect = words::<4>(host, a[1])?.map(|v| v as i32);
    let size = analysis.required_bytes(rect)?;
    if size > a.u32(3) as usize {
        return Err(dw::Error::INSUFFICIENT_BUFFER.into());
    }
    memory::validate_output(host, a[2], size)?;
    let mut out = Vec::new();
    out.try_reserve_exact(size)
        .map_err(|_| Error::OUT_OF_MEMORY)?;
    out.resize(size, 0);
    analysis.create_alpha_texture(kind, rect, &mut out)?;
    memory::bytes(host, a[2], &out)
}
