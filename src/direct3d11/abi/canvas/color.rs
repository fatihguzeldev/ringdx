//! IDWriteColorGlyphRunEnumerator lends one packed run until MoveNext or
//! Release. Keep the face alive independently from the original guest run.
use super::super::InterfaceRef;
use super::*;
use std::{cell::Cell, ops::Range};

pub(in super::super) struct Layers {
    pub(in super::super) face: Cell<Option<InterfaceRef>>,
    runs: Vec<dw::ColorGlyphRun>,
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
        let fixed = (end + p + 26).next_multiple_of(p);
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

impl Process {
    pub(super) fn translate_color(
        &mut self,
        host: &mut impl Host,
        a: Arguments<'_>,
    ) -> Result<u64> {
        let origin = [a.u32(0), a.u32(1)].map(f32::from_bits);
        if a.u32(4) > 2 || a[5] != 0 && !floats::<6>(host, a[5])?.into_iter().all(f32::is_finite) {
            return Err(Error::INVALID_ARGUMENT);
        }
        let (run, face) = self.glyph_run(host, a[2])?;
        let description = (a[3] != 0)
            .then(|| Description::read(host, a[3], run.glyphs.len()))
            .transpose()?;
        let runs = match run.color_runs(origin, a.u32(6)) {
            Ok(runs) => runs,
            Err(e) => {
                self.output_optional(host, a[7], None, I::WriteColorGlyphRunEnumerator)?;
                return Err(e.into());
            }
        };
        let value = Rc::new(Canvas::Layers(Layers {
            face: Cell::new(None),
            runs,
            description,
            cursor: Cell::new(0),
        }));
        self.retain_reference(face)?;
        if let Err(e) = self.canvas_reference(host, a[7], &value) {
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
            4 => {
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
