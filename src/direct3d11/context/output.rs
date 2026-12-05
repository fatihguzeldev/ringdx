use super::{Device, Error, ImmediateContext, Result, replace};
use crate::{
    direct3d11::{FeatureLevel, state_cache::StateCache},
    graphics::{
        BlendFactor, Compare, Cull, Rect, SignedRect, StencilState,
        modern::{COLOR_TARGET_SLOTS, DepthReadOnly, RasterRegions, TextureAspect},
        programmable::{FillMode, LogicOp, Raster},
    },
};
use std::rc::Rc;

pub use crate::graphics::programmable::ConservativeRasterizationMode;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DepthStencilDesc {
    pub depth_enable: bool,
    pub depth_write: bool,
    pub depth_compare: Compare,
    pub stencil: Option<[StencilState; 2]>,
}

impl Default for DepthStencilDesc {
    fn default() -> Self {
        Self {
            depth_enable: true,
            depth_write: true,
            depth_compare: Compare::Less,
            stencil: None,
        }
    }
}

pub use crate::graphics::modern::ColorOutput as BlendDesc;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct BlendTargetsDesc {
    pub alpha_to_coverage: bool,
    pub independent: bool,
    pub targets: [BlendDesc; COLOR_TARGET_SLOTS],
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RasterizerDesc {
    pub cull: Cull,
    pub front_counter_clockwise: bool,
    pub depth_bias: i32,
    pub slope_scaled_depth_bias: f32,
    pub scissor_enable: bool,
}

impl Default for RasterizerDesc {
    fn default() -> Self {
        Self {
            cull: Cull::CounterClockwise,
            front_counter_clockwise: false,
            depth_bias: 0,
            slope_scaled_depth_bias: 0.0,
            scissor_enable: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RasterizerOptions {
    pub fill: FillMode,
    pub depth_clip_enable: bool,
    pub depth_bias_clamp: f32,
    pub multisample_enable: bool,
    pub antialiased_line_enable: bool,
}

impl Default for RasterizerOptions {
    fn default() -> Self {
        Self {
            fill: FillMode::Solid,
            depth_clip_enable: true,
            depth_bias_clamp: 0.0,
            multisample_enable: false,
            antialiased_line_enable: false,
        }
    }
}

#[derive(Clone, Copy, Default)]
pub(in crate::direct3d11) struct RasterizerConfig {
    pub(super) desc: RasterizerDesc,
    options: RasterizerOptions,
    forced_sample_count: u32,
    conservative: ConservativeRasterizationMode,
}

#[derive(Clone)]
pub struct DepthStencilState(Device, pub(in crate::direct3d11) Rc<DepthStencilDesc>);

impl DepthStencilState {
    pub fn desc(&self) -> DepthStencilDesc {
        *self.1
    }

    pub fn device(&self) -> Device {
        self.0.clone()
    }

    pub fn same_object(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.1, &other.1)
    }
}

#[derive(Clone)]
pub struct BlendState(Device, pub(in crate::direct3d11) Rc<BlendConfig>);

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub(in crate::direct3d11) struct BlendConfig {
    desc: BlendTargetsDesc,
    logic_op: Option<LogicOp>,
    d3d10_desc: Option<Rc<[u8]>>,
}

impl BlendState {
    pub fn desc(&self) -> BlendDesc {
        self.1.desc.targets[0]
    }

    pub fn targets_desc(&self) -> BlendTargetsDesc {
        self.1.desc
    }

    pub fn logic_op(&self) -> Option<LogicOp> {
        self.1.logic_op
    }
    pub(in crate::direct3d11) fn d3d10_desc(&self) -> Option<&[u8]> {
        self.1.d3d10_desc.as_deref()
    }

    pub fn device(&self) -> Device {
        self.0.clone()
    }

    pub fn same_object(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.1, &other.1)
    }
}

#[derive(Clone)]
pub struct RasterizerState(Device, pub(in crate::direct3d11) Rc<RasterizerConfig>);

impl RasterizerState {
    pub fn desc(&self) -> RasterizerDesc {
        self.1.desc
    }

    pub fn options(&self) -> RasterizerOptions {
        self.1.options
    }

    pub fn forced_sample_count(&self) -> u32 {
        self.1.forced_sample_count
    }

    pub fn conservative_rasterization(&self) -> ConservativeRasterizationMode {
        self.1.conservative
    }

    pub fn device(&self) -> Device {
        self.0.clone()
    }

    pub fn same_object(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.1, &other.1)
    }
}

#[derive(Default)]
pub(super) struct StateObjects {
    depth: StateCache<DepthStencilDesc, DepthStencilDesc>,
    blend: StateCache<BlendConfig, BlendConfig>,
    rasterizer: StateCache<[u32; 12], RasterizerConfig>,
}

#[derive(Clone, Default)]
pub(super) struct OutputBindings {
    depth: Option<Rc<DepthStencilDesc>>,
    stencil_ref: u8,
    blend: Option<Rc<BlendConfig>>,
    blend_factor: Option<[f32; 4]>,
    sample_mask: Option<u32>,
    pub(super) rasterizer: Option<Rc<RasterizerConfig>>,
    scissors: Rc<[SignedRect]>,
}

pub(super) struct DrawOutput {
    pub(super) raster: Raster,
    pub(super) color_outputs: [BlendDesc; COLOR_TARGET_SLOTS],
    pub(super) alpha_to_coverage: bool,
    pub(super) depth_bias_slope: f32,
    pub(super) depth_bias_clamp: f32,
    pub(super) depth_clip_enable: bool,
    pub(super) front_counter_clockwise: bool,
    pub(super) line_rasterization: crate::graphics::modern::LineRasterization,
    pub(super) scissor: Option<Rect>,
    pub(super) scissors: Option<Rc<[SignedRect]>>,
    pub(super) stencil_reference: u32,
    pub(super) blend_constant: [f32; 4],
}

impl OutputBindings {
    pub(super) fn forced_sample_count(&self) -> u32 {
        self.rasterizer
            .as_ref()
            .map_or(0, |state| state.forced_sample_count)
    }

    pub(super) fn conservative_rasterization(&self) -> bool {
        self.rasterizer
            .as_ref()
            .is_some_and(|state| state.conservative == ConservativeRasterizationMode::On)
    }

    pub(super) fn depth_stencil_enabled(&self) -> bool {
        let state = self.depth.as_deref().copied().unwrap_or_default();
        state.depth_enable || state.stencil.is_some()
    }

    pub(super) fn prepare(
        &self,
        cull_override: Option<Cull>,
        depth: Option<crate::graphics::PixelFormat>,
        samples: u32,
        read_only: DepthReadOnly,
    ) -> DrawOutput {
        let RasterizerConfig {
            desc: rasterizer,
            options,
            forced_sample_count,
            conservative,
        } = self.rasterizer.as_deref().copied().unwrap_or_default();
        let depth_state = self.depth.as_deref().copied().unwrap_or_default();
        let logic_op = self.blend.as_deref().and_then(|blend| blend.logic_op);
        let blend = self
            .blend
            .as_deref()
            .map(|blend| blend.desc)
            .unwrap_or_default();
        let mut raster = Raster {
            cull: cull_override.unwrap_or(rasterizer.cull),
            fill: options.fill,
            depth_bias: if depth.is_some() {
                rasterizer.depth_bias
            } else {
                0
            },
            sample_mask: self.sample_mask.unwrap_or(u32::MAX)
                & u32::MAX
                    .checked_shr(32u32.saturating_sub(samples))
                    .unwrap_or(0),
            logic_op,
            forced_sample_count,
            conservative,
            ..Default::default()
        };
        if depth.is_some() && depth_state.depth_enable {
            raster.depth_test = depth_state.depth_compare;
            raster.depth_write =
                depth_state.depth_write && !read_only.contains(TextureAspect::Depth);
        }
        if depth.is_some_and(crate::graphics::PixelFormat::has_stencil)
            && let Some([mut front, mut back]) = depth_state.stencil
        {
            if read_only.contains(TextureAspect::Stencil) {
                front.write_mask = 0;
                back.write_mask = 0;
            }
            let (cw, ccw) = if rasterizer.front_counter_clockwise {
                (back, front)
            } else {
                (front, back)
            };
            raster.stencil = Some(cw);
            raster.ccw_stencil = Some(ccw);
        }
        let scissors = rasterizer.scissor_enable.then(|| self.scissors.clone());
        DrawOutput {
            raster,
            color_outputs: if blend.independent {
                blend.targets
            } else {
                [blend.targets[0]; COLOR_TARGET_SLOTS]
            },
            alpha_to_coverage: blend.alpha_to_coverage,
            depth_bias_slope: if depth.is_some() {
                rasterizer.slope_scaled_depth_bias
            } else {
                0.0
            },
            depth_bias_clamp: if depth.is_some() {
                options.depth_bias_clamp
            } else {
                0.0
            },
            depth_clip_enable: options.depth_clip_enable,
            front_counter_clockwise: rasterizer.front_counter_clockwise,
            line_rasterization: if options.multisample_enable {
                crate::graphics::modern::LineRasterization::Quadrilateral
            } else if options.antialiased_line_enable {
                crate::graphics::modern::LineRasterization::Antialiased
            } else {
                crate::graphics::modern::LineRasterization::Aliased
            },
            scissor: RasterRegions::new(&[], scissors.as_deref()).scissor(0),
            scissors,
            stencil_reference: self.stencil_ref.into(),
            blend_constant: self.blend_factor.unwrap_or([1.0; 4]),
        }
    }
}

impl Device {
    pub fn create_depth_stencil_state(&self, desc: DepthStencilDesc) -> Result<DepthStencilState> {
        self.dxgi_device().check_live()?;
        if let Some([front, back]) = desc.stencil {
            if front.read_mask != back.read_mask || front.write_mask != back.write_mask {
                return Err(Error::INVALID_ARGUMENT);
            }
            if front != back && self.is_downlevel() {
                return Err(Error::UNSUPPORTED);
            }
        }
        let desc = self
            .context_state()
            .output_states
            .depth
            .intern(desc, desc)?;
        Ok(DepthStencilState(self.clone(), desc))
    }

    pub fn create_blend_state(&self, desc: BlendDesc) -> Result<BlendState> {
        let mut targets = BlendTargetsDesc::default();
        targets.targets[0] = desc;
        self.create_blend_state_targets(targets)
    }

    pub fn create_blend_state_targets(&self, desc: BlendTargetsDesc) -> Result<BlendState> {
        self.create_blend_state_with_logic(desc, None)
    }

    pub fn create_blend_state_with_logic(
        &self,
        desc: BlendTargetsDesc,
        logic_op: Option<LogicOp>,
    ) -> Result<BlendState> {
        self.create_blend_object(desc, logic_op, None)
    }

    pub(in crate::direct3d11) fn create_d3d10_blend_state(
        &self,
        desc: BlendTargetsDesc,
        native_desc: &[u8],
    ) -> Result<BlendState> {
        self.create_blend_object(desc, None, Some(Rc::from(native_desc)))
    }

    fn create_blend_object(
        &self,
        desc: BlendTargetsDesc,
        logic_op: Option<LogicOp>,
        d3d10_desc: Option<Rc<[u8]>>,
    ) -> Result<BlendState> {
        self.dxgi_device().check_live()?;
        if logic_op.is_some() {
            if desc.independent || desc.targets[0].blend.is_some() {
                return Err(Error::INVALID_ARGUMENT);
            }
            if !self.2.output_logic || self.is_downlevel() {
                return Err(Error::UNSUPPORTED);
            }
        }
        let level = self.feature_level();
        if desc.alpha_to_coverage && self.is_downlevel() {
            return Err(Error::UNSUPPORTED);
        }
        let count = if desc.independent {
            COLOR_TARGET_SLOTS
        } else {
            1
        };
        let shared_equation = desc.targets[..count].iter().find_map(|target| target.blend);
        for (slot, target) in desc.targets[..count].iter().enumerate() {
            if target.write_mask & !0xf != 0 {
                return Err(Error::INVALID_ARGUMENT);
            }
            if level.is_some_and(|level| {
                (level < FeatureLevel::Level10_1
                    && target.blend.is_some()
                    && target.blend != shared_equation)
                    || (level < FeatureLevel::Level9_3
                        && target.write_mask != desc.targets[0].write_mask)
            }) {
                return Err(Error::UNSUPPORTED);
            }
            if target.uses_second_source() {
                if slot != 0 {
                    return Err(Error::INVALID_ARGUMENT);
                }
                if self.is_downlevel() {
                    return Err(Error::UNSUPPORTED);
                }
            }
            if let Some([rgb, alpha]) = target.blend {
                let is_color = |factor| {
                    matches!(
                        factor,
                        BlendFactor::SrcColor
                            | BlendFactor::InvSrcColor
                            | BlendFactor::DstColor
                            | BlendFactor::InvDstColor
                            | BlendFactor::Src1Color
                            | BlendFactor::InvSrc1Color
                    )
                };
                if is_color(alpha.source)
                    || is_color(alpha.destination)
                    || [alpha.source, alpha.destination, rgb.destination]
                        .contains(&BlendFactor::SrcAlphaSat)
                {
                    return Err(Error::INVALID_ARGUMENT);
                }
                if self.is_downlevel() && rgb.source == BlendFactor::SrcAlphaSat {
                    return Err(Error::UNSUPPORTED);
                }
            }
        }
        let config = BlendConfig {
            desc,
            logic_op,
            d3d10_desc,
        };
        let state = self
            .context_state()
            .output_states
            .blend
            .intern(config.clone(), config)?;
        Ok(BlendState(self.clone(), state))
    }

    pub fn create_rasterizer_state(&self, desc: RasterizerDesc) -> Result<RasterizerState> {
        self.create_rasterizer_state_with_options(desc, RasterizerOptions::default())
    }

    pub fn create_rasterizer_state_with_options(
        &self,
        desc: RasterizerDesc,
        options: RasterizerOptions,
    ) -> Result<RasterizerState> {
        self.create_rasterizer_state_with_forced_samples(desc, options, 0)
    }

    pub fn create_rasterizer_state_with_forced_samples(
        &self,
        desc: RasterizerDesc,
        options: RasterizerOptions,
        forced_sample_count: u32,
    ) -> Result<RasterizerState> {
        self.create_rasterizer_state2(
            desc,
            options,
            forced_sample_count,
            ConservativeRasterizationMode::Off,
        )
    }

    pub fn create_rasterizer_state2(
        &self,
        desc: RasterizerDesc,
        options: RasterizerOptions,
        forced_sample_count: u32,
        conservative: ConservativeRasterizationMode,
    ) -> Result<RasterizerState> {
        self.dxgi_device().check_live()?;
        if !matches!(forced_sample_count, 0 | 1 | 4 | 8 | 16) {
            return Err(Error::INVALID_ARGUMENT);
        }
        let level = self.feature_level();
        if forced_sample_count != 0
            && (!self.2.forced_sampling
                || self.is_downlevel()
                || forced_sample_count > 1
                    && level.is_some_and(|level| level < FeatureLevel::Level11_0)
                || forced_sample_count == 16
                    && level.is_some_and(|level| level < FeatureLevel::Level11_1))
        {
            return Err(Error::UNSUPPORTED);
        }
        if options.fill == FillMode::Points
            || !desc.slope_scaled_depth_bias.is_finite()
            || !options.depth_bias_clamp.is_finite()
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        if self.is_downlevel() && options.depth_bias_clamp != 0.0 {
            return Err(Error::INVALID_ARGUMENT);
        }
        if conservative == ConservativeRasterizationMode::On {
            if options.fill != FillMode::Solid {
                return Err(Error::INVALID_ARGUMENT);
            }
            if self.raster_capabilities().conservative_rasterization_tier == 0 {
                return Err(Error::UNSUPPORTED);
            }
        }
        let depth_key = |value: f32| if value == 0.0 { 0 } else { value.to_bits() };
        let key = [
            desc.cull as u32,
            u32::from(desc.front_counter_clockwise),
            desc.depth_bias as u32,
            depth_key(desc.slope_scaled_depth_bias),
            u32::from(desc.scissor_enable),
            u32::from(options.depth_clip_enable),
            depth_key(options.depth_bias_clamp),
            u32::from(options.multisample_enable),
            u32::from(options.antialiased_line_enable),
            options.fill as u32,
            forced_sample_count,
            conservative as u32,
        ];
        let desc = self.context_state().output_states.rasterizer.intern(
            key,
            RasterizerConfig {
                desc,
                options,
                forced_sample_count,
                conservative,
            },
        )?;
        Ok(RasterizerState(self.clone(), desc))
    }

    pub fn raster_capabilities(&self) -> crate::graphics::modern::RasterCapabilities {
        let capabilities = self.2.raster_capabilities;
        match self.feature_level() {
            Some(level) if level < FeatureLevel::Level11_0 => Default::default(),
            Some(FeatureLevel::Level11_0) => crate::graphics::modern::RasterCapabilities {
                typed_uav_load_additional_formats: capabilities.typed_uav_load_additional_formats,
                ..Default::default()
            },
            _ => capabilities,
        }
    }

    fn is_downlevel(&self) -> bool {
        self.feature_level()
            .is_some_and(|level| level <= FeatureLevel::Level9_3)
    }
}

impl ImmediateContext {
    pub fn set_depth_stencil_state(
        &self,
        state: Option<&DepthStencilState>,
        stencil_reference: u32,
    ) -> Result<()> {
        self.0.dxgi_device().check_live()?;
        if state.is_some_and(|state| !self.0.same_object(&state.0)) {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.context_state().update(|bindings| {
            let output = &mut bindings.output;
            let changed = replace(
                &mut output.depth,
                state.map(|state| state.1.clone()),
                Rc::ptr_eq,
            );
            let previous = std::mem::replace(&mut output.stencil_ref, stencil_reference as u8);
            changed || previous != output.stencil_ref
        });
        Ok(())
    }

    pub fn depth_stencil_state(&self) -> (Option<DepthStencilState>, u32) {
        let bindings = self.context_state().bindings.borrow();
        let output = &bindings.output;
        (
            output
                .depth
                .as_ref()
                .map(|state| DepthStencilState(self.0.clone(), state.clone())),
            output.stencil_ref.into(),
        )
    }

    pub fn set_blend_state(
        &self,
        state: Option<&BlendState>,
        blend_factor: Option<[f32; 4]>,
        sample_mask: u32,
    ) -> Result<()> {
        self.0.dxgi_device().check_live()?;
        if state.is_some_and(|state| !self.0.same_object(&state.0))
            || blend_factor.is_some_and(|factor| !factor.into_iter().all(f32::is_finite))
            || sample_mask == 0 && self.0.is_downlevel()
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.context_state().update(|bindings| {
            let output = &mut bindings.output;
            let changed = replace(
                &mut output.blend,
                state.map(|state| state.1.clone()),
                Rc::ptr_eq,
            );
            let constant_changed = replace(&mut output.blend_factor, blend_factor, PartialEq::eq);
            let mask_changed = replace(&mut output.sample_mask, Some(sample_mask), PartialEq::eq);
            changed || constant_changed || mask_changed
        });
        Ok(())
    }

    pub fn blend_state(&self) -> (Option<BlendState>, [f32; 4], u32) {
        let bindings = self.context_state().bindings.borrow();
        let output = &bindings.output;
        (
            output
                .blend
                .as_ref()
                .map(|state| BlendState(self.0.clone(), state.clone())),
            output.blend_factor.unwrap_or([1.0; 4]),
            output.sample_mask.unwrap_or(u32::MAX),
        )
    }

    pub fn set_rasterizer_state(&self, state: Option<&RasterizerState>) -> Result<()> {
        self.0.dxgi_device().check_live()?;
        if state.is_some_and(|state| !self.0.same_object(&state.0)) {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.context_state().update(|bindings| {
            let previous_cull_override = bindings.cull.take();
            replace(
                &mut bindings.output.rasterizer,
                state.map(|state| state.1.clone()),
                Rc::ptr_eq,
            ) || previous_cull_override.is_some()
        });
        Ok(())
    }

    pub fn rasterizer_state(&self) -> Option<RasterizerState> {
        let bindings = self.context_state().bindings.borrow();
        Some(RasterizerState(
            self.0.clone(),
            bindings.output.rasterizer.clone()?,
        ))
    }

    pub fn set_scissor_rect(&self, scissor: Option<SignedRect>) -> Result<()> {
        self.set_scissor_rects(scissor.as_slice())
    }

    pub fn set_scissor_rects(&self, scissors: &[SignedRect]) -> Result<()> {
        self.0.dxgi_device().check_live()?;
        if scissors.len() > self.raster_region_slots()
            || scissors
                .iter()
                .any(|rect| rect.left > rect.right || rect.top > rect.bottom)
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.context_state().update(|bindings| {
            let bound = &mut bindings.output.scissors;
            if bound.as_ref() == scissors {
                return false;
            }
            *bound = Rc::from(scissors);
            true
        });
        Ok(())
    }

    pub fn scissor_rect(&self) -> Option<SignedRect> {
        self.context_state()
            .bindings
            .borrow()
            .output
            .scissors
            .first()
            .copied()
    }

    pub fn scissor_rects(&self) -> Rc<[SignedRect]> {
        self.context_state()
            .bindings
            .borrow()
            .output
            .scissors
            .clone()
    }
}
