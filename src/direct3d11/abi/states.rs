use super::{
    ContextMethod, DeviceMethod, Error, Host, Interface, Object, Process, Result, Value, Write,
    bindings::immediate_view,
    memory::{self, Arguments},
};
use crate::{
    direct3d11::{
        BlendDesc, BlendTargetsDesc, ConservativeRasterizationMode, DepthStencilDesc, Device,
        RasterizerDesc, RasterizerOptions, SamplerDesc, SamplerOptions, SamplerState,
    },
    graphics::{
        AddressMode, BlendFactor, Compare, Cull, StencilOp, StencilState,
        modern::{Filter, SamplerReduction},
        programmable::{Blend, BlendOp, FillMode, LogicOp},
    },
};

impl Process {
    pub(super) fn create_state(
        &mut self,
        host: &mut impl Host,
        device: &Device,
        method: DeviceMethod,
        args: Arguments<'_>,
    ) -> Result<u64> {
        args.count(2)?;
        let object = match method {
            DeviceMethod::CreateBlendState => Object::Blend(device.create_blend_state_targets(
                parse_blend(&memory::read::<264>(host, args[0])?, false)?.0,
            )?),
            DeviceMethod::CreateDepthStencilState => {
                Object::DepthState(device.create_depth_stencil_state(depth_desc(host, args[0])?)?)
            }
            DeviceMethod::CreateRasterizerState => {
                let (desc, options) = raster_desc(&memory::read::<40>(host, args[0])?)?;
                Object::Rasterizer(device.create_rasterizer_state_with_options(desc, options)?)
            }
            DeviceMethod::CreateSamplerState => {
                let (desc, options, reduction) = sampler_desc(host, args[0])?;
                Object::Sampler(
                    device.create_sampler_state_with_reduction(desc, options, reduction)?,
                )
            }
            _ => unreachable!(),
        };
        if args[1] == 0 {
            return Ok(1);
        }
        let interface = object.primary();
        self.output(host, args[1], object, interface)?;
        Ok(0)
    }

    pub(super) fn create_output_state1(
        &mut self,
        host: &mut impl Host,
        device: &Device,
        slot: u32,
        args: Arguments<'_>,
    ) -> Result<u64> {
        args.count(2)?;
        let (object, interface) = if slot == 45 {
            let desc = memory::read::<328>(host, args[0])?;
            let (desc, logic_op) = parse_blend(&desc, true)?;
            (
                Object::Blend(device.create_blend_state_with_logic(desc, logic_op)?),
                Interface::BlendState1,
            )
        } else {
            let desc = memory::read::<44>(host, args[0])?;
            let forced = memory::at_u32(&desc, 40);
            let (desc, options) = raster_desc(&desc)?;
            (
                Object::Rasterizer(
                    device.create_rasterizer_state_with_forced_samples(desc, options, forced)?,
                ),
                Interface::RasterizerState1,
            )
        };
        if args[1] == 0 {
            return Ok(1);
        }
        self.output(host, args[1], object, interface)?;
        Ok(0)
    }

    pub(super) fn output_state_call(
        &mut self,
        host: &mut impl Host,
        object: Object,
        slot: u32,
        args: Arguments<'_>,
    ) -> Result<u64> {
        if slot == 3 {
            let device = match object {
                Object::Blend(value) => value.device(),
                Object::DepthState(value) => value.device(),
                Object::Rasterizer(value) => value.device(),
                Object::Sampler(value) => value.device(),
                _ => unreachable!(),
            };
            return self.child_device(host, args, device);
        }
        if matches!(slot, 8 | 9) {
            args.count(1)?;
            return match object {
                Object::Blend(value) => memory::bytes(
                    host,
                    args[0],
                    &encode_blend(value.targets_desc(), true, value.logic_op()),
                ),
                Object::Rasterizer(value) => {
                    let mut desc = encode_raster(value.desc(), value.options());
                    desc.extend(value.forced_sample_count().to_le_bytes());
                    if slot == 9 {
                        desc.extend((value.conservative_rasterization() as u32).to_le_bytes());
                    }
                    memory::bytes(host, args[0], &desc)
                }
                _ => Err(super::NOT_IMPLEMENTED),
            };
        }
        if slot != 7 {
            return Err(super::NOT_IMPLEMENTED);
        }
        args.count(1)?;
        match object {
            Object::Blend(value) => memory::bytes(
                host,
                args[0],
                &encode_blend(value.targets_desc(), false, None),
            ),
            Object::DepthState(value) => memory::bytes(host, args[0], &encode_depth(value.desc())),
            Object::Rasterizer(value) => {
                memory::bytes(host, args[0], &encode_raster(value.desc(), value.options()))
            }
            Object::Sampler(value) => memory::bytes(host, args[0], &encode_sampler(&value)),
            _ => unreachable!(),
        }
    }

    pub(super) fn create_rasterizer_state2(
        &mut self,
        host: &mut impl Host,
        device: &Device,
        args: Arguments<'_>,
    ) -> Result<u64> {
        args.count(2)?;
        let data = memory::read::<48>(host, args[0])?;
        let (desc, options) = raster_desc(&data)?;
        let forced = memory::at_u32(&data, 40);
        let conservative = match memory::at_u32(&data, 44) {
            0 => ConservativeRasterizationMode::Off,
            1 => ConservativeRasterizationMode::On,
            _ => return Err(Error::INVALID_ARGUMENT),
        };
        let state = device.create_rasterizer_state2(desc, options, forced, conservative)?;
        if args[1] == 0 {
            return Ok(1);
        }
        self.output(
            host,
            args[1],
            Object::Rasterizer(state),
            Interface::RasterizerState2,
        )?;
        Ok(0)
    }

    pub(super) fn bind_output_state(
        &mut self,
        host: &mut impl Host,
        context: &Object,
        method: ContextMethod,
        args: Arguments<'_>,
    ) -> Result<u64> {
        macro_rules! bind {
            ($method:ident($($arg:expr),*)) => {
                match context {
                    Object::Immediate(ctx) => ctx.$method($($arg),*),
                    Object::Deferred(ctx) => ctx.borrow_mut().$method($($arg),*),
                    _ => unreachable!(),
                }
            };
        }
        macro_rules! state {
            ($kind:ident, $interface:ident, $address:expr) => {
                if $address == 0 {
                    None
                } else {
                    let Object::$kind(value) = self.get(host, $address, Interface::$interface)?
                    else {
                        return Err(Error::INVALID_ARGUMENT);
                    };
                    Some(value)
                }
            };
        }
        match method {
            ContextMethod::OMSetBlendState => {
                args.count(3)?;
                let state = state!(Blend, BlendState, args[0]);
                let colors = if args[1] == 0 {
                    None
                } else {
                    let desc = memory::read::<16>(host, args[1])?;
                    Some(std::array::from_fn(|index| {
                        f32::from_bits(memory::at_u32(&desc, index * 4))
                    }))
                };
                bind!(set_blend_state(state.as_ref(), colors, args.u32(2)))?;
            }
            ContextMethod::OMSetDepthStencilState => {
                args.count(2)?;
                let state = state!(DepthState, DepthStencilState, args[0]);
                bind!(set_depth_stencil_state(state.as_ref(), args.u32(1)))?;
            }
            ContextMethod::RSSetState => {
                args.count(1)?;
                let state = state!(Rasterizer, RasterizerState, args[0]);
                bind!(set_rasterizer_state(state.as_ref()))?;
            }
            ContextMethod::RSGetState => {
                args.count(1)?;
                let state = immediate_view(context)
                    .rasterizer_state()
                    .map(Object::Rasterizer);
                return self.output_optional(host, args[0], state, Interface::RasterizerState);
            }
            ContextMethod::OMGetDepthStencilState => {
                args.count(2)?;
                let (state, value) = immediate_view(context).depth_stencil_state();
                return self.output_state(
                    host,
                    args[0],
                    state.map(Object::DepthState),
                    Interface::DepthStencilState,
                    &[(args[1], &value.to_le_bytes())],
                );
            }
            ContextMethod::OMGetBlendState => {
                args.count(3)?;
                let (state, factor, mask) = immediate_view(context).blend_state();
                return self.output_state(
                    host,
                    args[0],
                    state.map(Object::Blend),
                    Interface::BlendState,
                    &[
                        (args[1], &factor.map(f32::to_le_bytes).concat()),
                        (args[2], &mask.to_le_bytes()),
                    ],
                );
            }
            _ => unreachable!(),
        }
        Ok(0)
    }

    fn output_state(
        &mut self,
        host: &mut impl Host,
        address: u64,
        object: Option<Object>,
        interface: Interface,
        additional: &[(u64, &[u8])],
    ) -> Result<u64> {
        let mut writes = Vec::with_capacity(additional.len() + 1);
        for &(address, bytes) in additional {
            if address != 0 {
                memory::span(host, address, bytes.len())?;
                writes.push(Write {
                    address,
                    value: Value::Bytes(bytes),
                });
            }
        }
        if address != 0 {
            memory::span(host, address, memory::pointer_bytes(host))?;
            let reference = object
                .map(|object| self.export(object, interface))
                .transpose()?;
            writes.push(Write {
                address,
                value: Value::Interface(reference),
            });
        }
        self.publish(host, &writes)?;
        Ok(0)
    }
}

fn depth_desc(host: &impl Host, address: u64) -> Result<DepthStencilDesc> {
    let desc = memory::read::<52>(host, address)?;
    let word = |offset| memory::at_u32(&desc, offset);
    let face = |offset: usize| -> Result<StencilState> {
        Ok(StencilState {
            fail: stencil(word(offset))?,
            depth_fail: stencil(word(offset + 4))?,
            pass: stencil(word(offset + 8))?,
            test: compare(word(offset + 12))?,
            read_mask: desc[16],
            write_mask: desc[17],
        })
    };
    Ok(DepthStencilDesc {
        depth_enable: word(0) != 0,
        depth_write: match word(4) {
            0 => false,
            1 => true,
            _ => return Err(Error::INVALID_ARGUMENT),
        },
        depth_compare: compare(word(8))?,
        stencil: if word(12) != 0 {
            Some([face(20)?, face(36)?])
        } else {
            None
        },
    })
}

fn encode_depth(desc: DepthStencilDesc) -> Vec<u8> {
    let default = StencilState {
        test: Compare::Always,
        fail: StencilOp::Keep,
        depth_fail: StencilOp::Keep,
        pass: StencilOp::Keep,
        read_mask: 0xff,
        write_mask: 0xff,
    };
    let [front, back] = desc.stencil.unwrap_or([default; 2]);
    let mut words = vec![
        u32::from(desc.depth_enable),
        u32::from(desc.depth_write),
        desc.depth_compare as u32 + 1,
        u32::from(desc.stencil.is_some()),
        u32::from(front.read_mask) | (u32::from(front.write_mask) << 8),
    ];
    for face in [front, back] {
        words.extend([
            face.fail as u32 + 1,
            face.depth_fail as u32 + 1,
            face.pass as u32 + 1,
            face.test as u32 + 1,
        ]);
    }
    words.into_iter().flat_map(u32::to_le_bytes).collect()
}

fn raster_desc(desc: &[u8]) -> Result<(RasterizerDesc, RasterizerOptions)> {
    let word = |offset| memory::at_u32(desc, offset);
    let fill = match word(0) {
        2 => FillMode::Wireframe,
        3 => FillMode::Solid,
        _ => return Err(Error::INVALID_ARGUMENT),
    };
    let ccw = word(8) != 0;
    let cull = match (word(4), ccw) {
        (1, _) => Cull::None,
        (2, false) | (3, true) => Cull::Clockwise,
        (3, false) | (2, true) => Cull::CounterClockwise,
        _ => return Err(Error::INVALID_ARGUMENT),
    };
    Ok((
        RasterizerDesc {
            cull,
            front_counter_clockwise: ccw,
            depth_bias: word(12) as i32,
            slope_scaled_depth_bias: f32::from_bits(word(20)),
            scissor_enable: word(28) != 0,
        },
        RasterizerOptions {
            fill,
            depth_clip_enable: word(24) != 0,
            depth_bias_clamp: f32::from_bits(word(16)),
            multisample_enable: word(32) != 0,
            antialiased_line_enable: word(36) != 0,
        },
    ))
}

fn encode_raster(desc: RasterizerDesc, options: RasterizerOptions) -> Vec<u8> {
    let cull = match (desc.cull, desc.front_counter_clockwise) {
        (Cull::None, _) => 1,
        (Cull::Clockwise, false) | (Cull::CounterClockwise, true) => 2,
        (Cull::CounterClockwise, false) | (Cull::Clockwise, true) => 3,
    };
    [
        match options.fill {
            FillMode::Solid => 3,
            FillMode::Wireframe => 2,
            FillMode::Points => unreachable!(),
        },
        cull,
        u32::from(desc.front_counter_clockwise),
        desc.depth_bias as u32,
        options.depth_bias_clamp.to_bits(),
        desc.slope_scaled_depth_bias.to_bits(),
        u32::from(options.depth_clip_enable),
        u32::from(desc.scissor_enable),
        u32::from(options.multisample_enable),
        u32::from(options.antialiased_line_enable),
    ]
    .map(u32::to_le_bytes)
    .concat()
}

pub(super) fn parse_blend(
    bytes: &[u8],
    revision1: bool,
) -> Result<(BlendTargetsDesc, Option<LogicOp>)> {
    let stride = if revision1 { 40 } else { 32 };
    let mut desc = BlendTargetsDesc {
        alpha_to_coverage: memory::at_u32(bytes, 0) != 0,
        independent: memory::at_u32(bytes, 4) != 0,
        ..BlendTargetsDesc::default()
    };
    let mut logic = None;
    for (target, raw) in desc
        .targets
        .iter_mut()
        .zip(bytes[8..].chunks_exact(stride))
        .take(if desc.independent { 8 } else { 1 })
    {
        let word = |offset| memory::at_u32(raw, offset);
        let blend = |offset| -> Result<Blend> {
            Ok(Blend {
                source: blend_factor(word(offset))?,
                destination: blend_factor(word(offset + 4))?,
                op: blend_operation(word(offset + 8))?,
            })
        };
        let enabled = word(0) != 0;
        if revision1 && word(4) != 0 {
            if desc.independent || enabled {
                return Err(Error::INVALID_ARGUMENT);
            }
            logic = Some(LogicOp::from_raw(word(32)).ok_or(Error::INVALID_ARGUMENT)?);
        }
        let base = if revision1 { 8 } else { 4 };
        *target = BlendDesc {
            blend: if enabled {
                Some([blend(base)?, blend(base + 12)?])
            } else {
                None
            },
            write_mask: raw[stride - 4],
        };
    }
    Ok((desc, logic))
}

pub(super) fn encode_blend(
    desc: BlendTargetsDesc,
    revision1: bool,
    operation: Option<LogicOp>,
) -> Vec<u8> {
    let mut words = Vec::with_capacity(if revision1 { 82 } else { 66 });
    words.extend([
        u32::from(desc.alpha_to_coverage),
        u32::from(desc.independent),
    ]);
    for (index, target) in desc.targets.into_iter().enumerate() {
        words.push(u32::from(target.blend.is_some()));
        let logic = (index == 0).then_some(operation).flatten();
        if revision1 {
            words.push(u32::from(logic.is_some()));
        }
        let default = Blend {
            source: BlendFactor::One,
            destination: BlendFactor::Zero,
            op: BlendOp::Add,
        };
        for blend in target.blend.unwrap_or([default; 2]) {
            words.extend([
                encode_blend_factor(blend.source),
                encode_blend_factor(blend.destination),
                blend.op as u32 + 1,
            ]);
        }
        if revision1 {
            words.push(logic.unwrap_or(LogicOp::Noop) as u32);
        }
        words.push(u32::from(target.write_mask));
    }
    words.into_iter().flat_map(u32::to_le_bytes).collect()
}

const ANISOTROPIC_FILTER: u32 = 0x55;
const COMPARISON_FILTER: u32 = 0x80;
const MINIMUM_FILTER: u32 = 0x100;
const MAXIMUM_FILTER: u32 = 0x180;

fn sampler_desc(
    host: &impl Host,
    address: u64,
) -> Result<(SamplerDesc, SamplerOptions, SamplerReduction)> {
    let raw = memory::read::<52>(host, address)?;
    let word = |offset| memory::at_u32(&raw, offset);
    let raw = word(0);
    let reduction = raw & MAXIMUM_FILTER;
    let bits = raw & !MAXIMUM_FILTER;
    let anisotropic = bits == ANISOTROPIC_FILTER;
    if !anisotropic && bits & !0x15 != 0 {
        return Err(Error::UNSUPPORTED);
    }
    let filter = |bit: u32| {
        if bits & bit != 0 {
            Filter::Linear
        } else {
            Filter::Point
        }
    };
    Ok((
        SamplerDesc {
            min: filter(0x10),
            mag: filter(0x4),
            mip: filter(0x1),
            u: address_mode(word(4))?,
            v: address_mode(word(8))?,
            w: address_mode(word(12))?,
            lod_min: f32::from_bits(word(44)),
            lod_max: f32::from_bits(word(48)),
        },
        SamplerOptions {
            max_anisotropy: anisotropic.then(|| word(20)),
            lod_bias: f32::from_bits(word(16)),
            mirror_once: [word(4), word(8), word(12)].map(|mode| mode == 5),
            border_color: [word(28), word(32), word(36), word(40)].map(f32::from_bits),
            comparison: (reduction == COMPARISON_FILTER)
                .then(|| compare(word(24)))
                .transpose()?,
        },
        match reduction {
            MINIMUM_FILTER => SamplerReduction::Minimum,
            MAXIMUM_FILTER => SamplerReduction::Maximum,
            _ => SamplerReduction::Weighted,
        },
    ))
}

fn encode_sampler(state: &SamplerState) -> Vec<u8> {
    let desc = state.desc();
    let bit = |filter| u32::from(filter == Filter::Linear);
    let (filter, max_anisotropy) = match state.max_anisotropy() {
        Some(max) => (ANISOTROPIC_FILTER, u32::from(max)),
        None => (
            (bit(desc.min) << 4) | (bit(desc.mag) << 2) | bit(desc.mip),
            1,
        ),
    };
    let comparison = state.comparison();
    let filter = filter
        | if comparison.is_some() {
            COMPARISON_FILTER
        } else {
            match state.reduction() {
                SamplerReduction::Weighted => 0,
                SamplerReduction::Minimum => MINIMUM_FILTER,
                SamplerReduction::Maximum => MAXIMUM_FILTER,
            }
        };
    let [u, v, w] = std::array::from_fn(|axis| {
        if state.mirror_once()[axis] {
            5
        } else {
            [desc.u, desc.v, desc.w][axis] as u32 + 1
        }
    });
    let [r, g, b, a] = state.border_color().map(f32::to_bits);
    [
        filter,
        u,
        v,
        w,
        state.lod_bias().to_bits(),
        max_anisotropy,
        comparison.map_or(1, |value| value as u32 + 1),
        r,
        g,
        b,
        a,
        desc.lod_min.to_bits(),
        desc.lod_max.to_bits(),
    ]
    .map(u32::to_le_bytes)
    .concat()
}

pub(super) fn compare(value: u32) -> Result<Compare> {
    [
        Compare::Never,
        Compare::Less,
        Compare::Equal,
        Compare::LessEqual,
        Compare::Greater,
        Compare::NotEqual,
        Compare::GreaterEqual,
        Compare::Always,
    ]
    .get(value.wrapping_sub(1) as usize)
    .copied()
    .ok_or(Error::INVALID_ARGUMENT)
}

pub(super) fn stencil(value: u32) -> Result<StencilOp> {
    [
        StencilOp::Keep,
        StencilOp::Zero,
        StencilOp::Replace,
        StencilOp::IncrementClamp,
        StencilOp::DecrementClamp,
        StencilOp::Invert,
        StencilOp::IncrementWrap,
        StencilOp::DecrementWrap,
    ]
    .get(value.wrapping_sub(1) as usize)
    .copied()
    .ok_or(Error::INVALID_ARGUMENT)
}

pub(super) fn blend_factor(value: u32) -> Result<BlendFactor> {
    use BlendFactor::*;
    match value {
        1 => Ok(Zero),
        2 => Ok(One),
        3 => Ok(SrcColor),
        4 => Ok(InvSrcColor),
        5 => Ok(SrcAlpha),
        6 => Ok(InvSrcAlpha),
        7 => Ok(DstAlpha),
        8 => Ok(InvDstAlpha),
        9 => Ok(DstColor),
        10 => Ok(InvDstColor),
        11 => Ok(SrcAlphaSat),
        14 => Ok(Constant),
        15 => Ok(InvConstant),
        16 => Ok(Src1Color),
        17 => Ok(InvSrc1Color),
        18 => Ok(Src1Alpha),
        19 => Ok(InvSrc1Alpha),
        _ => Err(Error::INVALID_ARGUMENT),
    }
}

pub(super) fn encode_blend_factor(value: BlendFactor) -> u32 {
    match value {
        BlendFactor::Constant => 14,
        BlendFactor::InvConstant => 15,
        BlendFactor::Src1Color => 16,
        BlendFactor::InvSrc1Color => 17,
        BlendFactor::Src1Alpha => 18,
        BlendFactor::InvSrc1Alpha => 19,
        value => value as u32 + 1,
    }
}

pub(super) fn blend_operation(value: u32) -> Result<BlendOp> {
    [
        BlendOp::Add,
        BlendOp::Subtract,
        BlendOp::ReverseSubtract,
        BlendOp::Min,
        BlendOp::Max,
    ]
    .get(value.wrapping_sub(1) as usize)
    .copied()
    .ok_or(Error::INVALID_ARGUMENT)
}

fn address_mode(value: u32) -> Result<AddressMode> {
    match value {
        1 => Ok(AddressMode::Wrap),
        2 => Ok(AddressMode::Mirror),
        3 | 5 => Ok(AddressMode::Clamp),
        4 => Ok(AddressMode::Border),
        _ => Err(Error::INVALID_ARGUMENT),
    }
}

impl Process {
    pub(super) fn bind_sample_states(
        &mut self,
        host: &mut impl Host,
        context: &Object,
        method: ContextMethod,
        args: Arguments<'_>,
    ) -> Result<u64> {
        use crate::shaders::dxbc::ResourceStage::{Domain, Geometry, Hull, Pixel, Vertex};
        use ContextMethod::*;
        args.count(3)?;
        let (stage, is_sampler, write) = match method {
            VSSetShaderResources => (Some(Vertex), false, true),
            PSSetShaderResources => (Some(Pixel), false, true),
            VSGetShaderResources => (Some(Vertex), false, false),
            PSGetShaderResources => (Some(Pixel), false, false),
            VSSetSamplers => (Some(Vertex), true, true),
            PSSetSamplers => (Some(Pixel), true, true),
            VSGetSamplers => (Some(Vertex), true, false),
            PSGetSamplers => (Some(Pixel), true, false),
            GSSetShaderResources => (Some(Geometry), false, true),
            GSGetShaderResources => (Some(Geometry), false, false),
            GSSetSamplers => (Some(Geometry), true, true),
            GSGetSamplers => (Some(Geometry), true, false),
            HSSetShaderResources => (Some(Hull), false, true),
            HSGetShaderResources => (Some(Hull), false, false),
            HSSetSamplers => (Some(Hull), true, true),
            HSGetSamplers => (Some(Hull), true, false),
            DSSetShaderResources => (Some(Domain), false, true),
            DSGetShaderResources => (Some(Domain), false, false),
            DSSetSamplers => (Some(Domain), true, true),
            DSGetSamplers => (Some(Domain), true, false),
            CSSetSamplers => (None, true, true),
            CSGetSamplers => (None, true, false),
            _ => unreachable!(),
        };
        let start = args.u32(0);
        let count = args.u32(1);
        let end = start.checked_add(count).ok_or(Error::INVALID_ARGUMENT)?;
        let limit = if is_sampler { 16 } else { 128 };
        if end > limit {
            return Err(Error::INVALID_ARGUMENT);
        }
        if count == 0 {
            return Ok(0);
        }
        let pointer = memory::pointer_bytes(host);
        memory::span(host, args[2], pointer * count as usize)?;
        let interface = if is_sampler {
            Interface::SamplerState
        } else {
            Interface::ShaderResourceView
        };
        let at = |slot| args[2] + u64::from(slot - start) * pointer as u64;
        let state = immediate_view(context);
        if !write {
            let bindings = (start..end).map(|slot| {
                let object = match (stage, is_sampler) {
                    (Some(stage), true) => state.stage_sampler(stage, slot).map(Object::Sampler),
                    (Some(stage), false) => state
                        .stage_shader_resource(stage, slot)
                        .map(Object::TextureSrv)
                        .or_else(|| {
                            state
                                .stage_buffer_resource(stage, slot)
                                .map(Object::BufferSrv)
                        }),
                    (None, _) => state.compute_sampler(slot).map(Object::Sampler),
                };
                (at(slot), object, interface)
            });
            return self.output_array(host, bindings);
        }
        let device = state.device();
        let objects = (start..end)
            .map(|slot| {
                let address = memory::pointer(host, at(slot))?;
                let object = (address != 0)
                    .then(|| self.get(host, address, interface))
                    .transpose()?;
                match object.as_ref() {
                    Some(Object::Sampler(sampler)) if device.same_object(&sampler.device()) => {}
                    Some(Object::TextureSrv(view)) if device.same_object(&view.device()) => {}
                    Some(Object::BufferSrv(view))
                        if !is_sampler && device.same_object(&view.device()) => {}
                    None => {}
                    _ => return Err(Error::INVALID_ARGUMENT),
                }
                Ok(object)
            })
            .collect::<Result<Vec<_>>>()?;
        macro_rules! bind {
            ($method:ident($($arg:expr),*)) => {
                match context {
                    Object::Immediate(ctx) => ctx.$method($($arg),*),
                    Object::Deferred(ctx) => ctx.borrow_mut().$method($($arg),*),
                    _ => unreachable!(),
                }
            };
        }
        for (slot, object) in (start..end).zip(objects) {
            match (stage, object) {
                (Some(stage), Some(Object::Sampler(value))) => {
                    bind!(set_stage_sampler(stage, slot, Some(&value)))?
                }
                (Some(stage), Some(Object::TextureSrv(value))) => {
                    bind!(set_stage_shader_resource(stage, slot, Some(&value)))?
                }
                (Some(stage), Some(Object::BufferSrv(value))) => {
                    bind!(set_stage_buffer_resource(stage, slot, Some(&value)))?
                }
                (Some(stage), None) if is_sampler => bind!(set_stage_sampler(stage, slot, None))?,
                (Some(stage), None) => bind!(set_stage_shader_resource(stage, slot, None))?,
                (None, Some(Object::Sampler(value))) => {
                    bind!(set_compute_sampler(slot, Some(&value)))?
                }
                (None, None) => bind!(set_compute_sampler(slot, None))?,
                _ => unreachable!(),
            }
        }
        Ok(0)
    }
}
