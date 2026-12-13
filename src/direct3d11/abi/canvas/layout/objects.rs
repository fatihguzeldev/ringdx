//! Text layout references are scoped to a particular format or layout. A
//! copied trimming sign is independent of later changes to its source format.
use super::*;
use crate::direct3d11::abi::{DwriteObject, InterfaceRef};
use std::collections::HashMap;

#[derive(Clone)]
enum Source {
    Native(InterfaceRef),
    Host(Rc<dyn DwriteObject>),
}
impl Source {
    fn native(&self) -> Option<InterfaceRef> {
        match self {
            Self::Native(r) => Some(*r),
            Self::Host(_) => None,
        }
    }
}
#[derive(Default)]
pub(in super::super::super) struct Objects {
    options: [u32; 3],
    sign: u64,
    // One pin per address even if a style interval is split by another edit.
    pins: HashMap<u64, (Source, bool)>,
}
impl Objects {
    pub(in super::super::super) fn references(&self) -> impl Iterator<Item = InterfaceRef> + '_ {
        self.pins.values().filter_map(|(s, _)| s.native())
    }
    pub(super) fn metrics_source(&self, id: u64) -> Option<Rc<dyn DwriteObject>> {
        match self.pins.get(&id) {
            Some((Source::Host(callback), _)) => Some(callback.clone()),
            _ => None,
        }
    }
    fn mark(&mut self, id: u64) {
        if let Some((_, used)) = self.pins.get_mut(&id) {
            *used = true;
        }
    }
}

impl Canvas {
    pub(in super::super) fn objects(&self) -> &RefCell<Objects> {
        match self {
            Self::Format(_, objects) | Self::Layout(_, objects) => objects,
            _ => unreachable!(),
        }
    }
}

impl Process {
    pub(super) fn layout_output(
        &mut self,
        host: &mut impl Host,
        out: u64,
        source: &Canvas,
        layout: dw::TextLayout,
    ) -> Result<u64> {
        memory::validate_output(host, out, memory::pointer_bytes(host))?;
        let original = source.objects().borrow();
        let mut objects = Objects {
            options: original.options,
            sign: original.sign,
            ..Default::default()
        };
        if let Some((pin, _)) = original.pins.get(&original.sign) {
            objects.pins.insert(original.sign, (pin.clone(), false));
        }
        drop(original);
        let value = Rc::new(Canvas::Layout(
            RefCell::new(Rc::new(layout)),
            Default::default(),
        ));
        let r = self.export(Object::Canvas(value.clone()), I::WriteTextLayout4)?;
        if let Some(pin) = objects.references().next()
            && let Err(e) = self.retain_reference(pin)
        {
            self.release(r)?;
            return Err(e);
        }
        *value.objects().borrow_mut() = objects;
        self.publish(
            host,
            &[Write {
                address: out,
                value: Value::Interface(Some(r)),
            }],
        )?;
        Ok(0)
    }

    fn attach(
        &mut self,
        host: &mut impl Host,
        owner: &Canvas,
        address: u64,
        inline: bool,
        apply: impl FnOnce(Option<dw::InlineObject>) -> Result<()>,
    ) -> Result<u64> {
        let mut candidate = None;
        let mut metrics = None;
        if address != 0 {
            memory::span(host, address, memory::pointer_bytes(host))?;
            let previous = owner
                .objects()
                .borrow()
                .pins
                .get(&address)
                .map(|(s, _)| s.clone());
            let source = if let Some(source) = previous.as_ref() {
                source.clone()
            } else {
                match host.interface(address) {
                    Ok(r) => {
                        self.object(r)?;
                        Source::Native(r)
                    }
                    Err(POINTER) => Source::Host(host.dwrite_retain_object(address)?),
                    Err(e) => return Err(e),
                }
            };
            if inline {
                let [width, height, baseline] = match &source {
                    Source::Native(r) => {
                        let Object::Canvas(value) = self.object(*r)? else {
                            return Err(NO_INTERFACE);
                        };
                        let Canvas::Ellipsis(sign) = value.as_ref() else {
                            return Err(NO_INTERFACE);
                        };
                        sign.metrics
                    }
                    Source::Host(callback) => callback.inline_metrics()?,
                };
                let object = dw::InlineObject {
                    id: address,
                    width,
                    height,
                    baseline,
                };
                if !object.valid() {
                    return Err(Error::INVALID_ARGUMENT);
                }
                metrics = Some(object);
            }
            if previous.is_none() {
                owner
                    .objects()
                    .borrow_mut()
                    .pins
                    .try_reserve(1)
                    .map_err(|_| Error::OUT_OF_MEMORY)?;
                if let Some(r) = source.native() {
                    self.retain_reference(r)?;
                }
                candidate = Some(source);
            }
        }
        if let Err(error) = apply(metrics) {
            if let Some(r) = candidate.as_ref().and_then(Source::native) {
                self.release(r)?;
            }
            return Err(error);
        }
        let mut objects = owner.objects().borrow_mut();
        if let Some(s) = candidate {
            objects.pins.insert(address, (s, false));
        }
        let sign = objects.sign;
        objects.mark(sign);
        if let Canvas::Layout(layout, _) = owner {
            for id in layout.borrow().attachments() {
                objects.mark(id);
            }
        }
        // Drop application leases only after the live map is no longer borrowed.
        let discarded: Vec<_> = objects
            .pins
            .extract_if(|_, (_, used)| !std::mem::take(used))
            .collect();
        drop(objects);
        for (_, (source, _)) in discarded {
            if let Some(r) = source.native() {
                self.release(r)?;
            }
        }
        Ok(0)
    }

    fn publish_object(
        &mut self,
        host: &mut impl Host,
        owner: &Canvas,
        id: u64,
        out: u64,
        details: u64,
        bytes: &[u8],
    ) -> Result<u64> {
        let width = memory::pointer_bytes(host);
        if details != 0 {
            memory::validate_output_pair(host, (out, width), (details, bytes.len()))?;
        } else {
            memory::validate_output(host, out, width)?;
        }
        let extra = Write {
            address: details,
            value: Value::Bytes(bytes),
        };
        let pin = owner
            .objects()
            .borrow()
            .pins
            .get(&id)
            .map(|(s, _)| s.clone());
        let reference = match pin {
            None if id == 0 => None,
            None => return Err(POINTER),
            Some(Source::Native(r)) => {
                self.retain_reference(r)?;
                Some(r)
            }
            Some(Source::Host(_)) => {
                host.dwrite_publish_object(id, out, (details != 0).then_some(extra))?;
                return Ok(0);
            }
        };
        let writes = [
            Write {
                address: out,
                value: Value::Interface(reference),
            },
            extra,
        ];
        self.publish(host, &writes[..1 + usize::from(details != 0)])?;
        Ok(0)
    }
    pub(super) fn trimming(
        &mut self,
        host: &mut impl Host,
        value: &Canvas,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<u64> {
        if slot == 17 {
            let objects = value.objects().borrow();
            let options = objects.options.map(u32::to_le_bytes);
            let sign = objects.sign;
            drop(objects);
            if a[0] == 0 {
                return Err(POINTER);
            }
            return self.publish_object(host, value, sign, a[1], a[0], options.as_flattened());
        }
        let options = words(host, a[0])?;
        let [kind, delimiter, count] = options;
        let delimiter = char::from_u32(delimiter).ok_or(Error::INVALID_ARGUMENT)?;
        if kind > 2 {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.attach(host, value, a[1], true, |inline| {
            let mut f = value.format()?;
            let m = f.style.face.metrics();
            let unit = f.style.em_size / f32::from(m.units_per_em);
            let sign = inline.unwrap_or(dw::InlineObject {
                id: 0,
                width: 0.,
                height: (m.ascent - m.descent) * unit,
                baseline: m.ascent * unit,
            });
            f.trimming = match kind {
                0 => None,
                1 => Some(dw::Trimming::Character(sign)),
                _ => Some(dw::Trimming::Word(sign)),
            };
            f.trimming_delimiter = (delimiter != '\0' && count != 0).then_some((delimiter, count));
            value.replace_format(f)?;
            let mut objects = value.objects().borrow_mut();
            objects.options = options;
            objects.sign = a[1];
            Ok(())
        })
    }
    pub(super) fn range_object(
        &mut self,
        host: &mut impl Host,
        value: &Canvas,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<u64> {
        let Canvas::Layout(state, _) = value else {
            return Err(NO_INTERFACE);
        };
        if slot >= 53 {
            let snapshot = state.borrow().clone();
            let (style, range) = snapshot.style_at(a.u32(0) as usize)?;
            let id = if slot == 53 {
                style.effect
            } else {
                style.inline_object.map(|o| o.id)
            };
            let bytes = [range.start as u32, range.len() as u32].map(u32::to_le_bytes);
            return self.publish_object(
                host,
                value,
                id.unwrap_or(0),
                a[1],
                a[2],
                bytes.as_flattened(),
            );
        }
        let range = range(a[1])?;
        self.attach(host, value, a[0], slot == 39, |inline| {
            Rc::make_mut(&mut state.borrow_mut()).edit_style(range, |old| {
                let mut style = old.clone();
                if slot == 39 {
                    style.inline_object = inline;
                } else {
                    style.effect = (a[0] != 0).then_some(a[0]);
                }
                Rc::new(style)
            })?;
            Ok(())
        })
    }
}

// Resolve the same pinned objects in Direct2D's existing text painter. Brush
// state is sampled at draw time, never while editing the text layout.
pub(in super::super) struct Paint<'a> {
    pub process: &'a Process,
    pub objects: &'a Objects,
    pub default: &'a d2::Brush,
    pub palette: Option<u32>,
    pub style: Option<d2::SvgGlyphStyle>,
    pub flags: u32,
}
impl d2::TextEffects for Paint<'_> {
    fn palette(&self) -> Option<u32> {
        self.palette
    }
    fn svg_glyph_style(&self) -> Option<&d2::SvgGlyphStyle> {
        self.style.as_ref()
    }
    fn snap_baseline(&self) -> bool {
        self.flags & 1 == 0
    }
    fn snap_color_bitmaps(&self) -> bool {
        self.flags & 8 == 0
    }
    fn brush(&mut self, id: u64) -> Option<d2::Brush> {
        let reference = self.objects.pins.get(&id)?.0.native()?;
        let Object::Canvas(canvas) = self.process.object(reference).ok()? else {
            return None;
        };
        let Canvas::Brush { brush, .. } = canvas.as_ref() else {
            return None;
        };
        Some(brush.clone())
    }
    fn draw_inline(
        &mut self,
        target: &mut d2::RenderTarget,
        origin: d2::Point,
        object: &dw::InlineObject,
        effect: Option<u64>,
    ) -> d2::Result<()> {
        let brush = effect
            .and_then(|id| self.brush(id))
            .unwrap_or_else(|| self.default.clone());
        let Some((source, _)) = self.objects.pins.get(&object.id) else {
            return Err(d2::Error::INVALID_ARGUMENT);
        };
        match source {
            Source::Native(r) => {
                let Ok(Object::Canvas(value)) = self.process.object(*r) else {
                    return Err(d2::Error::INVALID_ARGUMENT);
                };
                let Canvas::Ellipsis(sign) = value.as_ref() else {
                    return Err(d2::Error::INVALID_ARGUMENT);
                };
                target.draw_text_layout_with(origin, &sign.layout, &brush, self);
                Ok(())
            }
            Source::Host(callback) => callback.draw_inline(target, origin, &brush, effect),
        }
    }
}
