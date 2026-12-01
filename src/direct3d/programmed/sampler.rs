use super::{Device, Error, Result, TextureBinding, TextureKind, Usage, state::Member};
use crate::{
    graphics::{self as g, programmable as gpu},
    shaders::SamplerDimension as D,
};

/// An unbound programmable sampler reads opaque black, independent of sampler state.
pub(super) fn unbound(texel: &mut Option<g::Image>, dim: D) -> Result<gpu::Samples> {
    let image = match texel {
        Some(image) => image,
        None => texel.insert(g::Image::from_bytes(
            1,
            1,
            g::PixelFormat::Argb8888,
            4,
            vec![0, 0, 0, 255],
        )?),
    };
    let layers = if dim == D::Cube { 6 } else { 1 };
    Ok(gpu::Samples {
        images: vec![image.clone(); layers],
        layers: layers as u32,
        sampler: g::SamplerState {
            address_u: g::AddressMode::Clamp,
            address_v: g::AddressMode::Clamp,
            ..Default::default()
        },
        address_w: g::AddressMode::Clamp,
        mipmapped: false,
        srgb: false,
        options: Default::default(),
    })
}

pub(super) struct Sampler {
    filter: g::SamplerState,
    w: g::AddressMode,
    pub(super) mips: bool,
    pub(super) maximum_mip: u32,
    srgb: bool,
    options: gpu::SamplingOptions,
}
impl Sampler {
    pub(super) fn bind(self, images: Vec<g::Image>, layers: u32) -> gpu::Samples {
        gpu::Samples {
            images,
            layers,
            sampler: self.filter,
            address_w: self.w,
            mipmapped: self.mips,
            srgb: self.srgb,
            options: self.options,
        }
    }
}
impl Device {
    pub(super) fn validate_sampler(
        &self,
        slot: usize,
        texture: &TextureBinding,
        dim: D,
    ) -> Result<()> {
        self.sampler_for(slot, texture, dim).map(drop)
    }
    pub(super) fn sampler_for(
        &self,
        slot: usize,
        texture: &TextureBinding,
        dim: D,
    ) -> Result<Sampler> {
        if slot >= 20
            || !matches!(
                (dim, texture.kind()),
                (D::D2, TextureKind::Texture2D)
                    | (D::Cube, TextureKind::Cube)
                    | (D::Volume, TextureKind::Volume)
            )
        {
            return Err(Error::INVALID_CALL);
        }
        let state = |k| self.state.scalar(Member::Sampler(slot, k));
        let (mag, min, mip) = (state(5), state(6), state(7));
        match texture {
            TextureBinding::Color(_) => {
                if !(1..=3).contains(&mag) || !(1..=3).contains(&min) || mip > 2 {
                    return Err(Error::NOT_AVAILABLE);
                }
            }
            TextureBinding::Mono(m) => {
                let point = min == 1 && mag == 1;
                let convolution =
                    min == 8 && mag == 8 && !m.backing.usage().contains(Usage::TEXT_API);
                if slot >= 16 || mip != 0 || state(11) != 0 || (!point && !convolution) {
                    return Err(Error::INVALID_CALL);
                }
            }
        }
        let bias = f32::from_bits(state(8));
        if !bias.is_finite() || !(1..=16).contains(&state(10)) {
            return Err(Error::NOT_AVAILABLE);
        }
        if dim == D::Cube
            && (min == 3 || mag == 3)
            && state(10) > 1
            && (min == 1 || mag == 1 || mip == 1)
        {
            return Err(Error::NOT_AVAILABLE);
        }
        let address = |k| match state(k) {
            1 => Ok(g::AddressMode::Wrap),
            2 => Ok(g::AddressMode::Mirror),
            3 | 5 => Ok(g::AddressMode::Clamp),
            4 => Ok(g::AddressMode::Border),
            _ => Err(Error::NOT_AVAILABLE),
        };
        Ok(Sampler {
            filter: g::SamplerState {
                address_u: address(1)?,
                address_v: address(2)?,
                linear_mag: matches!(mag, 2 | 3),
                linear_min: matches!(min, 2 | 3),
                linear_mip: mip == 2,
            },
            w: address(3)?,
            mips: mip != 0,
            maximum_mip: state(9),
            srgb: state(11) != 0,
            options: gpu::SamplingOptions {
                mirror_once: [1, 2, 3].map(|k| state(k) == 5),
                border: state(4).rotate_left(8).to_be_bytes(),
                lod_bias: bias,
                // The realized texture already starts at the selected Direct3D mip.
                first_mip: 0,
                max_anisotropy: if min == 3 || mag == 3 {
                    state(10) as u8
                } else {
                    1
                },
            },
        })
    }
}
