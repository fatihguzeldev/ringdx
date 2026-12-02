use super::{Device, Error, FeatureLevel, ImmediateContext, Result};
use crate::graphics::{BlitCompletion, Renderer};
use std::{cell::RefCell, rc::Rc};

#[derive(Clone)]
pub struct EventQuery(Device, Rc<RefCell<Option<BlitCompletion>>>);

impl EventQuery {
    pub fn device(&self) -> Device {
        self.0.clone()
    }
}

impl Device {
    pub fn create_event_query(&self) -> Result<EventQuery> {
        self.dxgi_device().check_live()?;
        if !self.2.queue_completion {
            return Err(Error::UNSUPPORTED);
        }
        Ok(EventQuery(self.clone(), Rc::new(RefCell::new(None))))
    }
}

impl ImmediateContext {
    pub fn end_event(&self, renderer: &mut impl Renderer, query: &EventQuery) -> Result<()> {
        self.check_event_query(query)?;
        self.0.dxgi_device().check_renderer(renderer)?;
        let marker = renderer
            .blit_completion()
            .map_err(|error| self.0.render_error(error))?
            .ok_or(Error::UNSUPPORTED)?;
        *query.1.borrow_mut() = Some(marker);
        Ok(())
    }

    pub fn get_event_data(&self, query: &EventQuery) -> Result<bool> {
        self.check_event_query(query)?;
        let last_marker = query.1.borrow();
        last_marker
            .as_ref()
            .map(BlitCompletion::is_complete)
            .ok_or(Error::INVALID_CALL)
    }

    fn check_event_query(&self, query: &EventQuery) -> Result<()> {
        self.0.dxgi_device().check_live()?;
        if !self.0.same_object(&query.0) {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(())
    }
}

pub const FORMAT_IA_VERTEX_BUFFER: u32 = 0x2;
pub const FORMAT_IA_INDEX_BUFFER: u32 = 0x4;
pub const FORMAT_TEXTURE2D: u32 = 0x20;
pub const FORMAT_TEXTURE3D: u32 = 0x40;
pub const FORMAT_TEXTURECUBE: u32 = 0x80;
pub const FORMAT_SHADER_SAMPLE: u32 = 0x200;
pub const FORMAT_MIP: u32 = 0x1000;
pub const FORMAT_MIP_AUTOGEN: u32 = 0x2000;
pub const FORMAT_RENDER_TARGET: u32 = 0x4000;
pub const FORMAT_BLENDABLE: u32 = 0x8000;
pub const FORMAT_DEPTH_STENCIL: u32 = 0x10000;
pub const FORMAT_CPU_LOCKABLE: u32 = 0x20000;
pub const FORMAT_MULTISAMPLE_RESOLVE: u32 = 0x40000;
pub const FORMAT_DISPLAY: u32 = 0x80000;

pub const FEATURE_THREADING: u32 = 0;
pub const FEATURE_DOUBLES: u32 = 1;
pub const FEATURE_FORMAT_SUPPORT: u32 = 2;
pub const FEATURE_FORMAT_SUPPORT2: u32 = 3;
pub const FEATURE_D3D10_X_HARDWARE_OPTIONS: u32 = 4;
pub const FEATURE_D3D11_OPTIONS: u32 = 5;
pub const FEATURE_SHADER_MIN_PRECISION_SUPPORT: u32 = 8;

fn check_format_enum(format: u32) -> Result<()> {
    // 116–129 are unassigned, as are the gaps before the newest DXGI formats.
    if matches!(format, 0..=115 | 130..=132 | 189..=191) {
        Ok(())
    } else {
        Err(Error::INVALID_ARGUMENT)
    }
}

pub(super) fn format_support(level: Option<FeatureLevel>, format: u32) -> u32 {
    let vertex = super::shader::vertex_format_for_dxgi(format)
        .filter(|&vertex| super::shader::vertex_format_supported(level, vertex))
        .map_or(0, |_| FORMAT_IA_VERTEX_BUFFER);
    vertex
        | match format {
            42 if level != Some(FeatureLevel::Level9_1) => FORMAT_IA_INDEX_BUFFER,
            57 => FORMAT_IA_INDEX_BUFFER,
            28 | 87 => FORMAT_RENDER_TARGET | FORMAT_DISPLAY,
            _ => 0,
        }
}

impl Device {
    pub fn check_format_support(&self, format: u32) -> Result<u32> {
        check_format_enum(format)?;
        self.dxgi_device().check_live()?;
        Ok(if self.2.modern_draw {
            format_support(self.feature_level(), format)
        } else {
            0
        })
    }

    pub fn check_multisample_quality_levels(&self, format: u32, sample_count: u32) -> Result<u32> {
        if !(1..=32).contains(&sample_count) {
            return Err(Error::INVALID_ARGUMENT);
        }
        let support = self.check_format_support(format)?;
        Ok(u32::from(
            sample_count == 1 && support & FORMAT_RENDER_TARGET != 0,
        ))
    }

    pub fn check_feature_support(&self, feature: u32, data: &mut [u8]) -> Result<()> {
        let size = match feature {
            FEATURE_DOUBLES | FEATURE_D3D10_X_HARDWARE_OPTIONS => 4,
            FEATURE_THREADING
            | FEATURE_FORMAT_SUPPORT
            | FEATURE_FORMAT_SUPPORT2
            | FEATURE_SHADER_MIN_PRECISION_SUPPORT => 8,
            FEATURE_D3D11_OPTIONS => 56,
            _ => return Err(Error::INVALID_ARGUMENT),
        };
        if data.len() != size {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.dxgi_device().check_live()?;
        if matches!(feature, FEATURE_FORMAT_SUPPORT | FEATURE_FORMAT_SUPPORT2) {
            let format = u32::from_le_bytes(data[..4].try_into().unwrap());
            let support = self.check_format_support(format)?;
            let value = if feature == FEATURE_FORMAT_SUPPORT {
                support
            } else {
                0
            };
            data[4..].copy_from_slice(&value.to_le_bytes());
        } else {
            data.fill(0);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
