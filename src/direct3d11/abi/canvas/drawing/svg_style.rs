use super::*;

impl Process {
    pub(super) fn svg_style_call(
        &mut self,
        host: &mut impl Host,
        factory: &Rc<Canvas>,
        style: &RefCell<d2::SvgGlyphStyle>,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<u64> {
        match slot {
            4 | 6 => {
                let brush = (a[0] != 0).then(|| self.brush(host, a[0])).transpose()?;
                if slot == 4 {
                    style.borrow_mut().set_fill(brush.as_ref())?;
                } else {
                    // A null optional array clears the context dash pattern.
                    let n = if a[2] == 0 { 0 } else { a.u32(3) as usize };
                    if n > d2::SvgGlyphStyle::MAX_DASHES {
                        return Err(Error::INVALID_ARGUMENT);
                    }
                    let dashes = if n == 0 {
                        Vec::new()
                    } else {
                        memory::read_vec(host, a[2], n * 4)?
                            .chunks_exact(4)
                            .map(|v| f32::from_le_bytes(v.try_into().unwrap()))
                            .collect()
                    };
                    style.borrow_mut().set_stroke(
                        brush.as_ref(),
                        f32::from_bits(a.u32(1)),
                        &dashes,
                        f32::from_bits(a.u32(4)),
                    )?;
                }
            }
            5 | 8 => {
                let style = style.borrow();
                let brush = if slot == 5 {
                    style.fill()
                } else {
                    style.stroke()
                };
                let brush_out = slot == 5 || a[0] != 0;
                let mut writes = Vec::with_capacity(4);
                let width = style.stroke_width().to_le_bytes();
                let offset = style.dash_offset().to_le_bytes();
                let dashes;
                if slot == 8 {
                    let count = style.dashes().len().min(a.u32(3) as usize);
                    dashes = style.dashes()[..count]
                        .iter()
                        .flat_map(|v| v.to_le_bytes())
                        .collect::<Vec<_>>();
                    for (address, bytes) in
                        [(a[1], &width[..]), (a[2], &dashes[..]), (a[4], &offset[..])]
                    {
                        if address != 0 && !bytes.is_empty() {
                            writes.push(Write {
                                address,
                                value: Value::Bytes(bytes),
                            });
                        }
                    }
                }
                if brush_out {
                    writes.push(Write {
                        address: a[0],
                        value: Value::Interface(None),
                    });
                }
                // Validate every destination before exporting a new brush reference.
                let span = |write: &Write<'_>| {
                    (
                        write.address,
                        match write.value {
                            Value::Bytes(b) => b.len(),
                            Value::Interface(_) => memory::pointer_bytes(host),
                        },
                    )
                };
                for (index, write) in writes.iter().enumerate() {
                    let (address, len) = span(write);
                    memory::validate_output(host, address, len)?;
                    for previous in &writes[..index] {
                        memory::validate_output_pair(host, span(previous), (address, len))?;
                    }
                }
                if brush_out && let Some(brush) = brush {
                    let object = Canvas::Brush {
                        factory: factory.clone(),
                        brush: brush.clone(),
                    };
                    let interface = object.primary();
                    let reference = self.export(Object::Canvas(Rc::new(object)), interface)?;
                    writes.last_mut().unwrap().value = Value::Interface(Some(reference));
                }
                self.publish(host, &writes)?;
            }
            7 => return Ok(style.borrow().dashes().len() as u64),
            _ => return Err(NOT_IMPLEMENTED),
        }
        Ok(0)
    }
}
