use super::*;

impl Process {
    pub(super) fn set_layout_font(
        &self,
        host: &impl Host,
        state: &RefCell<Rc<dw::TextLayout>>,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<u64> {
        let range = range(a[1])?;
        let mut layout = state.borrow_mut();
        let layout = Rc::make_mut(&mut layout);
        match slot {
            30 => {
                let value = self.canvas_value(host, a[0], I::WriteFontCollection)?;
                let Canvas::Collection(collection) = value.as_ref() else {
                    return Err(Error::INVALID_ARGUMENT);
                };
                layout.edit_font(range, |f| f.collection = collection.clone())?;
            }
            31 => {
                let family = Rc::<str>::from(name(host, a[0])?);
                if family.is_empty() {
                    return Err(Error::INVALID_ARGUMENT);
                }
                layout.edit_font(range, |f| f.family = family.clone())?;
            }
            32 => {
                let weight = attrs(a.u32(0), 5, 0)?.weight;
                layout.edit_font(range, |f| f.attributes.weight = weight)?;
            }
            33 => {
                let style = attrs(400, 5, a.u32(0))?.style;
                layout.edit_font(range, |f| f.attributes.style = style)?;
            }
            34 => {
                let stretch = attrs(400, a.u32(0), 0)?.stretch;
                layout.edit_font(range, |f| f.attributes.stretch = stretch)?;
            }
            _ => unreachable!(),
        }
        Ok(0)
    }
    pub(super) fn layout_selection(
        &mut self,
        host: &mut impl Host,
        layout: &dw::TextLayout,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<u64> {
        let position = a.u32(0) as usize;
        let (font, range) = layout.font_at(position)?;
        let span = [range.start as u32, range.len() as u32].map(u32::to_le_bytes);
        let text = matches!(slot, 46 | 57);
        let output = a[if text { 3 } else { 2 }];
        if matches!(slot, 44 | 55) {
            let object = if slot == 44 {
                Some(Canvas::Collection(font.collection.clone()))
            } else {
                let typography = &layout.style_at(position)?.0.typography;
                (!typography.features().is_empty())
                    .then(|| Canvas::Typography(RefCell::new(typography.clone())))
            };
            let width = memory::pointer_bytes(host);
            if output != 0 {
                memory::validate_output_pair(host, (a[1], width), (output, 8))?;
            } else {
                memory::validate_output(host, a[1], width)?;
            }
            let reference = object
                .map(|value| {
                    let interface = value.primary();
                    self.export(Object::Canvas(Rc::new(value)), interface)
                })
                .transpose()?;
            let writes = [
                Write {
                    address: a[1],
                    value: Value::Interface(reference),
                },
                Write {
                    address: output,
                    value: Value::Bytes(span.as_flattened()),
                },
            ];
            self.publish(host, &writes[..1 + usize::from(output != 0)])?;
            return Ok(0);
        }
        let publish = |host: &mut _, bytes: &[u8]| {
            analysis::publish(
                host,
                [
                    (a[1], bytes),
                    (
                        output,
                        if output != 0 {
                            span.as_flattened()
                        } else {
                            &[]
                        },
                    ),
                ],
            )
        };
        if text {
            let value = if slot == 46 {
                &font.family
            } else {
                &layout.style_at(position)?.0.locale
            };
            return publish(host, &fonts::string_bytes(a.u32(2), value)?);
        }
        let scalar = match slot {
            45 => font.family.encode_utf16().count() as u32,
            47 => u32::from(font.attributes.weight),
            48 => font.attributes.style as u32,
            49 => u32::from(font.attributes.stretch),
            _ => unreachable!(),
        };
        publish(host, &scalar.to_le_bytes())
    }
}
