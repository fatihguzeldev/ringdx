//! IDWriteColorGlyphRunEnumerator lends one packed run until MoveNext or
//! Release. Keep the face alive independently from the original guest run.
use super::super::InterfaceRef;
use super::*;
use std::{cell::Cell, ops::Range};

pub(in super::super) struct Layers {
    pub(in super::super) face: Cell<Option<InterfaceRef>>,
    runs: Vec<dw::ColorGlyphRun>,
    measuring_mode: u32,
    description: Option<Description>,
    cursor: Cell<usize>,
}

struct Description {
    locale: Vec<u8>,
    text: Vec<u16>,
    ranges: Vec<Range<usize>>,
    position: u32,
}

impl Description {
    fn read(host: &impl Host, address: u64, count: usize) -> Result<Self> {
        let p = memory::pointer_bytes(host);
        let bytes = memory::read_vec(host, address, p * 4 + 4)?;
        let ptr = |i| memory::at_pointer(host, &bytes, i * p);
        let len = memory::at_u32(&bytes, p * 2);
        let position = memory::at_u32(&bytes, p * 4);
        if len > 65535 || position.checked_add(len).is_none() {
            return Err(Error::INVALID_ARGUMENT);
        }
        let locale = if ptr(0) == 0 {
            Vec::new()
        } else {
            fonts::name(host, ptr(0))?
                .encode_utf16()
                .chain([0])
                .flat_map(u16::to_le_bytes)
                .collect()
        };
        let text = layout::utf16(host, ptr(1), len)?;
        let indices = if ptr(3) == 0 {
            (0..len)
                .map(|i| i.min(count.saturating_sub(1) as u32) as u16)
                .collect()
        } else {
            layout::utf16(host, ptr(3), len)?
        };
        let mut ranges = vec![0..0; count];
        for (i, index) in indices.into_iter().enumerate() {
            let range = ranges
                .get_mut(index as usize)
                .ok_or(Error::INVALID_ARGUMENT)?;
            if range.start == range.end {
                range.start = i;
            } else if range.end != i {
                return Err(Error::INVALID_ARGUMENT);
            }
            range.end = i + 1;
        }
        Ok(Self {
            locale,
            text,
            ranges,
            position,
        })
    }
}

fn put(data: &mut [u8], offset: usize, bytes: &[u8]) {
    data[offset..offset + bytes.len()].copy_from_slice(bytes);
}

impl Layers {
    fn current(&self) -> Result<&dw::ColorGlyphRun> {
        self.cursor
            .get()
            .checked_sub(1)
            .and_then(|i| self.runs.get(i))
            .ok_or(Error(0x8000ffff))
    }
    fn publish(&self, host: &mut impl Host, out: u64) -> Result<u64> {
        let layer = self.current()?;
        let glyph = layer.run.glyphs[0];
        let p = memory::pointer_bytes(host);
        let end = 4 * p + 16;
        let extension = (end + p + 26).next_multiple_of(p);
        let fixed = extension + 8;
        let desc = fixed + 16;
        let text = desc + 5 * p;
        let range = self
            .description
            .as_ref()
            .map_or(0..0, |d| d.ranges[layer.position].clone());
        let locale = text + 4 * range.len();
        let size = self
            .description
            .as_ref()
            .map_or(desc, |d| locale + d.locale.len());
        let mut bytes = vec![0; size];
        let base = host.allocate_mapping(&bytes, true)?;
        let result = (|| {
            memory::validate_output_pair(host, (base, size), (out, p))?;
            let ptr = |bytes: &mut [u8], field: usize, offset: usize| {
                put(bytes, field, &(base + offset as u64).to_le_bytes()[..p])
            };
            put(&mut bytes, p, &layer.run.em_size.to_le_bytes());
            put(&mut bytes, p + 4, &1u32.to_le_bytes());
            ptr(&mut bytes, p + 8, fixed);
            ptr(&mut bytes, 2 * p + 8, fixed + 4);
            ptr(&mut bytes, 3 * p + 8, fixed + 8);
            bytes[4 * p + 8] = u8::from(layer.run.sideways);
            bytes[4 * p + 12] = layer.run.bidi_level;
            put(
                &mut bytes,
                end + p,
                layer.baseline.map(f32::to_le_bytes).as_flattened(),
            );
            put(
                &mut bytes,
                end + p + 8,
                layer
                    .color
                    .unwrap_or_default()
                    .map(f32::to_le_bytes)
                    .as_flattened(),
            );
            put(&mut bytes, end + p + 24, &layer.palette_index.to_le_bytes());
            put(&mut bytes, extension, &layer.image_format.to_le_bytes());
            put(
                &mut bytes,
                extension + 4,
                &self.measuring_mode.to_le_bytes(),
            );
            put(&mut bytes, fixed, &glyph.id.to_le_bytes());
            put(&mut bytes, fixed + 4, &glyph.advance.to_le_bytes());
            put(
                &mut bytes,
                fixed + 8,
                &glyph.offset.advance_offset.to_le_bytes(),
            );
            put(
                &mut bytes,
                fixed + 12,
                &glyph.offset.ascender_offset.to_le_bytes(),
            );
            if let Some(d) = &self.description {
                ptr(&mut bytes, end, desc);
                if !d.locale.is_empty() {
                    ptr(&mut bytes, desc, locale);
                    put(&mut bytes, locale, &d.locale);
                }
                if !range.is_empty() {
                    ptr(&mut bytes, desc + p, text);
                    ptr(&mut bytes, desc + 3 * p, text + 2 * range.len());
                }
                put(
                    &mut bytes,
                    desc + 2 * p,
                    &(range.len() as u32).to_le_bytes(),
                );
                put(
                    &mut bytes,
                    desc + 4 * p,
                    &(d.position + range.start as u32).to_le_bytes(),
                );
                for (i, c) in d.text[range].iter().enumerate() {
                    put(&mut bytes, text + 2 * i, &c.to_le_bytes());
                }
            }
            host.publish(&[
                Write {
                    address: base,
                    value: Value::Interface(self.face.get()),
                },
                Write {
                    address: base + p as u64,
                    value: Value::Bytes(&bytes[p..]),
                },
                Write {
                    address: out,
                    value: Value::Bytes(&base.to_le_bytes()[..p]),
                },
            ])?;
            Ok(base)
        })();
        if result.is_err() {
            host.release_mapping(base);
        }
        result
    }
}

fn measuring_mode(host: &impl Host, mode: u32, address: u64) -> Result<dw::MeasuringMode> {
    let transform = if address == 0 {
        [1., 0., 0., 1.]
    } else {
        let m = floats::<6>(host, address)?;
        if !m.into_iter().all(f32::is_finite) {
            return Err(Error::INVALID_ARGUMENT);
        }
        [m[0], m[1], m[2], m[3]]
    };
    Ok(match mode {
        0 => dw::MeasuringMode::Natural,
        1 => dw::MeasuringMode::GdiClassic {
            pixels_per_dip: 1.,
            transform,
        },
        2 => dw::MeasuringMode::GdiNatural {
            pixels_per_dip: 1.,
            transform,
        },
        _ => return Err(Error::INVALID_ARGUMENT),
    })
}

impl Process {
    pub(super) fn glyph_origins(
        &self,
        host: &mut impl Host,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<u64> {
        let (origin, mode, out) = if slot == 41 {
            (point(a[1]), dw::MeasuringMode::Natural, a[2])
        } else {
            (point(a[2]), measuring_mode(host, a.u32(1), a[3])?, a[4])
        };
        let (run, _) = self.glyph_run(host, a[0])?;
        let bytes: Vec<_> = run
            .origins(origin, mode)?
            .into_iter()
            .flatten()
            .flat_map(f32::to_le_bytes)
            .collect();
        analysis::publish(host, [(out, &bytes)])
    }

    pub(super) fn translate_color(
        &mut self,
        host: &mut impl Host,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<u64> {
        let (origin, base, formats) = if slot == 28 {
            ([a.u32(0), a.u32(1)].map(f32::from_bits), 2, 7)
        } else {
            (point(a[0]), 1, a.u32(3))
        };
        let measure = if slot == 57 { 5 } else { 4 };
        let level = if slot == 57 && formats & dw::paint::COLR_PAINT_TREE != 0 {
            paint::level(a.u32(4))?
        } else {
            dw::paint::FeatureLevel::None
        };
        let mode = measuring_mode(host, a.u32(measure), a[measure + 1])?;
        let out = a[measure + 3];
        let (run, face) = self.glyph_run(host, a[base])?;
        let description = (a[base + 1] != 0)
            .then(|| Description::read(host, a[base + 1], run.glyphs.len()))
            .transpose()?;
        let runs = match run.color_runs_with_paint(origin, a.u32(measure + 2), formats, mode, level)
        {
            Ok(runs) => runs,
            Err(e) => {
                self.output_optional(host, out, None, I::WriteColorGlyphRunEnumerator)?;
                return Err(e.into());
            }
        };
        let value = Rc::new(Canvas::Layers(Layers {
            face: Cell::new(None),
            runs,
            measuring_mode: a.u32(measure),
            description,
            cursor: Cell::new(0),
        }));
        self.retain_reference(face)?;
        if let Err(e) = self.canvas_reference(host, out, &value) {
            self.release(face)?;
            return Err(e);
        }
        let Canvas::Layers(layers) = value.as_ref() else {
            unreachable!()
        };
        layers.face.set(Some(face));
        Ok(0)
    }
    pub(super) fn layer_call(
        &mut self,
        host: &mut impl Host,
        id: u64,
        layers: &Layers,
        slot: u32,
        out: u64,
    ) -> Result<u64> {
        match slot {
            3 => {
                let next = layers.cursor.get().saturating_add(1);
                memory::bytes(
                    host,
                    out,
                    &u32::from(next <= layers.runs.len()).to_le_bytes(),
                )?;
                if let Some(address) = self.borrowed_mappings.remove(&id) {
                    host.release_mapping(address);
                }
                layers.cursor.set(next);
            }
            4 | 5 => {
                if let Some(address) = self.borrowed_mappings.get(&id) {
                    let p = memory::pointer_bytes(host);
                    return memory::bytes(host, out, &address.to_le_bytes()[..p]);
                }
                self.borrowed_mappings
                    .try_reserve(1)
                    .map_err(|_| Error::OUT_OF_MEMORY)?;
                let address = layers.publish(host, out)?;
                self.borrowed_mappings.insert(id, address);
            }
            _ => return Err(NOT_IMPLEMENTED),
        }
        Ok(0)
    }
}
