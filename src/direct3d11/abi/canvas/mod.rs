//! Direct2D and DirectWrite share the calling process and its COM identity table.
//! Native objects own their resource domains. Only this adapter handles guest memory.
use super::{
    Error, Host, Interface as I, NO_INTERFACE, NOT_IMPLEMENTED, Object, Process, Result, Value,
    Write,
    memory::{self, Arguments},
};
use crate::{direct2d as d2, directwrite as dw, graphics::Renderer};
use std::rc::Rc;

impl From<dw::Error> for Error {
    fn from(error: dw::Error) -> Self {
        Self(error.0)
    }
}
impl From<d2::Error> for Error {
    fn from(error: d2::Error) -> Self {
        Self(error.0)
    }
}

#[derive(Default)]
pub(super) struct Bindings {
    fonts: dw::Factories,
    shared: Option<Rc<Canvas>>,
}

pub(super) enum Canvas {
    Drawing(d2::Factory),
    Writing(dw::Factory),
    Collection(dw::FontCollection),
}

impl Canvas {
    pub(super) fn primary(&self) -> I {
        match self {
            Self::Drawing(_) => I::D2dFactory1,
            Self::Writing(_) => I::WriteFactory,
            Self::Collection(_) => I::WriteFontCollection,
        }
    }
}

fn pair(host: &mut impl Host, x: u64, y: u64, values: [u32; 2]) -> Result<u64> {
    memory::validate_output_pair(host, (x, 4), (y, 4))?;
    host.publish(&[
        Write {
            address: x,
            value: Value::Bytes(&values[0].to_le_bytes()),
        },
        Write {
            address: y,
            value: Value::Bytes(&values[1].to_le_bytes()),
        },
    ])?;
    Ok(0)
}

impl Process {
    fn canvas_output(&mut self, host: &mut impl Host, out: u64, value: Canvas) -> Result<u64> {
        let interface = value.primary();
        self.output(host, out, Object::Canvas(Rc::new(value)), interface)?;
        Ok(0)
    }

    pub(super) fn canvas_factory(
        &mut self,
        host: &mut impl Host,
        writing: bool,
        kind: u32,
        iid: u64,
        options: u64,
        out: u64,
    ) -> Result<u64> {
        memory::validate_output(host, out, memory::pointer_bytes(host))?;
        let requested = I::from_iid(&memory::read(host, iid)?);
        let primary = if writing {
            I::WriteFactory
        } else {
            I::D2dFactory1
        };
        let Some(requested) = requested.filter(|iid| primary.derives(*iid)) else {
            self.output_optional(host, out, None, I::Unknown)?;
            return Err(NO_INTERFACE);
        };
        let value = if writing {
            let kind = match kind {
                0 => dw::FactoryType::Shared,
                1 => dw::FactoryType::Isolated,
                _ => return Err(Error::INVALID_ARGUMENT),
            };
            let factory = self.canvas.fonts.create_factory(kind, &requested.iid())?;
            if kind == dw::FactoryType::Shared {
                self.canvas
                    .shared
                    .get_or_insert_with(|| Rc::new(Canvas::Writing(factory)))
                    .clone()
            } else {
                Rc::new(Canvas::Writing(factory))
            }
        } else {
            if options != 0 && u32::from_le_bytes(memory::read(host, options)?) > 3 {
                return Err(Error::INVALID_ARGUMENT);
            }
            let kind = match kind {
                0 => d2::FactoryType::SingleThreaded,
                1 => d2::FactoryType::MultiThreaded,
                _ => return Err(Error::INVALID_ARGUMENT),
            };
            Rc::new(Canvas::Drawing(d2::Factory::new(
                kind,
                host.d2d_desktop_dpi()?,
            )?))
        };
        self.output(host, out, Object::Canvas(value), requested)?;
        Ok(0)
    }

    pub(super) fn canvas_method(
        &mut self,
        host: &mut impl Host,
        _renderer: &mut impl Renderer,
        value: Rc<Canvas>,
        slot: u32,
        args: Arguments<'_>,
    ) -> Result<u64> {
        let signature = value.primary().signature(slot).ok_or(NO_INTERFACE)?;
        args.count(usize::from(signature.args) - 1)?;
        match value.as_ref() {
            Canvas::Drawing(factory) => match slot {
                3 => {
                    factory.reload_system_metrics(host.d2d_desktop_dpi()?)?;
                    Ok(0)
                }
                4 => pair(
                    host,
                    args[0],
                    args[1],
                    factory.desktop_dpi().map(f32::to_bits),
                ),
                _ => Err(NOT_IMPLEMENTED),
            },
            Canvas::Writing(factory) => match slot {
                3 => {
                    memory::validate_output(host, args[0], memory::pointer_bytes(host))?;
                    if let Some(fonts) = host.dwrite_system_fonts(args.u32(1) != 0)? {
                        self.canvas.fonts.refresh(fonts);
                    }
                    self.canvas_output(
                        host,
                        args[0],
                        Canvas::Collection(factory.system_collection()),
                    )
                }
                _ => Err(NOT_IMPLEMENTED),
            },
            Canvas::Collection(collection) if slot == 3 => Ok(collection.families().len() as u64),
            _ => Err(NOT_IMPLEMENTED),
        }
    }
}
