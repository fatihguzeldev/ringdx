//! The native snapshot owns the raster settings. Hold its guest interface
//! alongside it so Save/RestoreDrawingState also preserve COM identity.
use super::*;

pub(super) fn text_mode(code: u32) -> Result<TextAntialias> {
    match code {
        0 => Ok(TextAntialias::Default),
        1 => Ok(TextAntialias::ClearType),
        2 => Ok(TextAntialias::Grayscale),
        3 => Ok(TextAntialias::Aliased),
        _ => Err(Error::INVALID_ARGUMENT),
    }
}
pub(super) fn text_code(mode: TextAntialias) -> u32 {
    match mode {
        TextAntialias::Default => 0,
        TextAntialias::ClearType => 1,
        TextAntialias::Grayscale => 2,
        TextAntialias::Aliased => 3,
    }
}
pub(super) fn blend(code: u32) -> Result<PrimitiveBlend> {
    match code {
        0 => Ok(PrimitiveBlend::SourceOver),
        1 => Ok(PrimitiveBlend::Copy),
        2 => Ok(PrimitiveBlend::Min),
        3 => Ok(PrimitiveBlend::Add),
        4 => Ok(PrimitiveBlend::Max),
        _ => Err(Error::INVALID_ARGUMENT),
    }
}
pub(super) fn blend_code(mode: PrimitiveBlend) -> Result<u32> {
    match mode {
        PrimitiveBlend::SourceOver => Ok(0),
        PrimitiveBlend::Copy => Ok(1),
        PrimitiveBlend::Min => Ok(2),
        PrimitiveBlend::Add => Ok(3),
        PrimitiveBlend::Max => Ok(4),
        PrimitiveBlend::DestinationIn
        | PrimitiveBlend::DestinationOut
        | PrimitiveBlend::SubpixelRed
        | PrimitiveBlend::SubpixelGreen
        | PrimitiveBlend::SubpixelBlue => Err(d2::Error::UNSUPPORTED.into()),
    }
}
pub(super) fn units(code: u32) -> Result<d2::UnitMode> {
    match code {
        0 => Ok(d2::UnitMode::Dips),
        1 => Ok(d2::UnitMode::Pixels),
        _ => Err(Error::INVALID_ARGUMENT),
    }
}

fn description(
    host: &impl Host,
    address: u64,
    extended: bool,
    mut state: d2::DrawingState,
) -> Result<d2::DrawingState> {
    let mut bytes = [0; 56];
    let count = if extended { 56 } else { 48 };
    memory::span(host, address, count)?;
    host.read(address, &mut bytes[..count])?;
    state.antialias = antialias(memory::at_u32(&bytes, 0))?;
    state.text_antialias = text_mode(memory::at_u32(&bytes, 4))?;
    state.tags = std::array::from_fn(|i| {
        u64::from_le_bytes(bytes[8 + i * 8..16 + i * 8].try_into().unwrap())
    });
    state.transform = Matrix(std::array::from_fn(|i| {
        f32::from_bits(memory::at_u32(&bytes, 24 + 4 * i))
    }));
    if extended {
        state.blend = blend(memory::at_u32(&bytes, 48))?;
        state.units = units(memory::at_u32(&bytes, 52))?;
    }
    Ok(state)
}

pub(super) fn rendering(params: &Option<Rc<Canvas>>) -> Option<dw::RenderingParams> {
    match params.as_deref() {
        Some(Canvas::Params(p)) => Some(*p),
        _ => None,
    }
}

impl Process {
    pub(super) fn canvas_params(
        &self,
        host: &impl Host,
        address: u64,
    ) -> Result<Option<Rc<Canvas>>> {
        (address != 0)
            .then(|| self.canvas_value(host, address, I::WriteRenderingParams))
            .transpose()
    }
    pub(super) fn output_params(
        &mut self,
        host: &mut impl Host,
        out: u64,
        params: &Option<Rc<Canvas>>,
    ) -> Result<u64> {
        self.output_optional(
            host,
            out,
            params.clone().map(Object::Canvas),
            I::WriteRenderingParams,
        )
    }
    pub(in super::super) fn create_state_block(
        &mut self,
        host: &mut impl Host,
        owner: &Rc<Canvas>,
        slot: u32,
        a: Arguments<'_>,
    ) -> Result<u64> {
        let Canvas::Drawing(factory, _) = owner.as_ref() else {
            return Err(Error::INVALID_ARGUMENT);
        };
        let mut initial = d2::DrawingState::default();
        if a[0] != 0 {
            initial = description(host, a[0], slot == 20, initial)?;
        }
        let params = self.canvas_params(host, a[1])?;
        initial.text_params = rendering(&params);
        self.canvas_output(
            host,
            a[2],
            Canvas::State {
                factory: owner.clone(),
                block: factory.create_drawing_state_block(initial),
                params: RefCell::new(params),
            },
        )
    }
    pub(super) fn block_call(
        &mut self,
        host: &mut impl Host,
        block: &d2::StateBlock,
        params: &RefCell<Option<Rc<Canvas>>>,
        slot: u32,
        address: u64,
    ) -> Result<u64> {
        let mut state = block.description();
        match slot {
            4 | 8 => {
                let mut bytes = [0; 56];
                bytes[..4].copy_from_slice(&(state.antialias as u32).to_le_bytes());
                bytes[4..8].copy_from_slice(&text_code(state.text_antialias).to_le_bytes());
                bytes[8..24].copy_from_slice(state.tags.map(u64::to_le_bytes).as_flattened());
                bytes[24..48]
                    .copy_from_slice(state.transform.0.map(f32::to_le_bytes).as_flattened());
                if slot == 8 {
                    bytes[48..52].copy_from_slice(&blend_code(state.blend)?.to_le_bytes());
                    bytes[52..].copy_from_slice(&(state.units as u32).to_le_bytes());
                }
                return memory::bytes(host, address, &bytes[..if slot == 8 { 56 } else { 48 }]);
            }
            5 | 9 => block.set_description(description(host, address, slot == 9, state)?),
            6 => {
                let value = self.canvas_params(host, address)?;
                state.text_params = rendering(&value);
                block.set_description(state);
                params.replace(value);
            }
            7 => return self.output_params(host, address, &params.borrow()),
            _ => return Err(NOT_IMPLEMENTED),
        }
        Ok(0)
    }
}
