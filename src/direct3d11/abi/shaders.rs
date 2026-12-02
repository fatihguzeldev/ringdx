use super::{
    ContextMethod, DeviceMethod, Error, Host, Interface, Object, Process, Result, Value, Write,
    memory::{self, Arguments},
};
use crate::{
    direct3d11::{
        ComputeShader, Device, DomainShader, GeometryShader, HullShader, InputElement, InputLayout,
        PixelShader, StreamOutputElement, VertexShader,
    },
    graphics::modern::VertexFormat,
};

macro_rules! shader_handles {
    ($(($stage:ident, $handle:ident, $create:ident, $set:ident, $get:ident, $create_slot:ident, $set_slot:ident, $get_slot:ident)),+ $(,)?) => {
        #[derive(Clone)]
        pub(super) enum Shader {
            $($stage($handle),)+
        }

        impl Shader {
            pub(super) fn device(&self) -> Device {
                match self { $(Self::$stage(shader) => shader.device(),)+ }
            }

            pub(super) fn interface(&self) -> Interface {
                match self { $(Self::$stage(_) => Interface::$handle,)+ }
            }

            pub(super) fn weak_native(&self) -> crate::direct3d11::WeakNative {
                match self {
                    Self::Vertex(shader) => crate::direct3d11::weak_native(&shader.1),
                    Self::Pixel(shader) => crate::direct3d11::weak_native(&shader.1),
                    Self::Geometry(shader) => crate::direct3d11::weak_native(&shader.1),
                    Self::Hull(shader) => shader.weak_native(),
                    Self::Domain(shader) => shader.weak_native(),
                    Self::Compute(shader) => shader.weak_native(),
                }
            }
        }

        impl Process {
            pub(super) fn create_shader(
                &mut self, host: &mut impl Host, device: &Device, method: DeviceMethod,
                args: Arguments<'_>,
            ) -> Result<u64> {
                args.count(4)?;
                if args[2] != 0 {
                    return Err(Error::UNSUPPORTED);
                }
                let bytecode = memory::read_vec(host, args[0], usize::try_from(args[1]).map_err(|_| Error::INVALID_ARGUMENT)?)?;
                let shader = match method {
                    $(DeviceMethod::$create_slot => Shader::$stage(device.$create(&bytecode)?),)+
                    _ => unreachable!(),
                };
                self.output_shader(host, args[3], shader)
            }

            pub(super) fn bind_shader(
                &self, host: &impl Host, context: &Object, method: ContextMethod,
                args: Arguments<'_>,
            ) -> Result<u64> {
                args.count(3)?;
                if args.u32(2) != 0 {
                    return Err(Error::UNSUPPORTED);
                }
                match method {
                    $(ContextMethod::$set_slot => {
                        let shader = if args[0] == 0 {
                            None
                        } else {
                            let Object::Shader(Shader::$stage(shader)) = self.get(host, args[0], Interface::$handle)? else {
                                return Err(Error::INVALID_ARGUMENT);
                            };
                            Some(shader)
                        };
                        match context {
                            Object::Immediate(ctx) => ctx.$set(shader.as_ref())?,
                            Object::Deferred(ctx) => ctx.borrow_mut().$set(shader.as_ref())?,
                            _ => unreachable!(),
                        }
                    })+
                    _ => unreachable!(),
                }
                Ok(0)
            }

            pub(super) fn get_shader(
                &mut self, host: &mut impl Host, context: &Object, method: ContextMethod,
                args: Arguments<'_>,
            ) -> Result<u64> {
                args.count(3)?;
                let context = match context {
                    Object::Immediate(ctx) => ctx.clone(),
                    Object::Deferred(ctx) => ctx.borrow().state_context().clone(),
                    _ => unreachable!(),
                };
                let shader = match method {
                    $(ContextMethod::$get_slot => context.$get().map(Shader::$stage),)+
                    _ => unreachable!(),
                };
                let mut writes = Vec::with_capacity(2);
                if args[2] != 0 {
                    memory::span(host, args[2], 4)?;
                    writes.push(Write { address: args[2], value: Value::Bytes(&[0; 4]) });
                }
                if args[0] != 0 {
                    memory::span(host, args[0], memory::pointer_bytes(host))?;
                    let reference = shader.map(|shader| {
                        let interface = shader.interface();
                        self.export(Object::Shader(shader), interface)
                    }).transpose()?;
                    writes.push(Write { address: args[0], value: Value::Interface(reference) });
                }
                self.publish(host, &writes)?;
                Ok(0)
            }
        }
    };
}

shader_handles! {
    (Vertex, VertexShader, create_vertex_shader, set_vertex_shader, vertex_shader, CreateVertexShader, VSSetShader, VSGetShader),
    (Pixel, PixelShader, create_pixel_shader, set_pixel_shader, pixel_shader, CreatePixelShader, PSSetShader, PSGetShader),
    (Geometry, GeometryShader, create_geometry_shader, set_geometry_shader, geometry_shader, CreateGeometryShader, GSSetShader, GSGetShader),
    (Hull, HullShader, create_hull_shader, set_hull_shader, hull_shader, CreateHullShader, HSSetShader, HSGetShader),
    (Domain, DomainShader, create_domain_shader, set_domain_shader, domain_shader, CreateDomainShader, DSSetShader, DSGetShader),
    (Compute, ComputeShader, create_compute_shader, set_compute_shader, compute_shader, CreateComputeShader, CSSetShader, CSGetShader),
}

impl Process {
    fn output_shader(&mut self, host: &mut impl Host, output: u64, shader: Shader) -> Result<u64> {
        if output == 0 {
            return Ok(1);
        }
        let interface = shader.interface();
        self.output(host, output, Object::Shader(shader), interface)?;
        Ok(0)
    }

    pub(super) fn create_input_layout(
        &mut self,
        host: &mut impl Host,
        device: &Device,
        args: Arguments<'_>,
    ) -> Result<u64> {
        args.count(5)?;
        let count = args.u32(1) as usize;
        if count > 32 {
            return Err(Error::INVALID_ARGUMENT);
        }
        let pointer = memory::pointer_bytes(host);
        let stride = pointer + 24;
        let records = if count == 0 {
            Vec::new()
        } else {
            memory::read_vec(host, args[0], count * stride)?
        };
        let names = records
            .chunks_exact(stride)
            .map(|record| string(host, memory::at_pointer(host, record, 0)))
            .collect::<Result<Vec<_>>>()?;
        let mut elements = Vec::with_capacity(count);
        for (record, name) in records.chunks_exact(stride).zip(&names) {
            let word = |offset| memory::at_u32(record, pointer + offset);
            let per_instance = match (word(16), word(20)) {
                (0, 0) => false,
                (1, 1) => true,
                (1, _) => return Err(Error::UNSUPPORTED),
                _ => return Err(Error::INVALID_ARGUMENT),
            };
            elements.push(InputElement {
                semantic: name,
                semantic_index: word(0),
                format: vertex_format(word(4))?,
                slot: word(8),
                offset: word(12),
                per_instance,
            });
        }
        let bytecode = memory::read_vec(
            host,
            args[2],
            usize::try_from(args[3]).map_err(|_| Error::INVALID_ARGUMENT)?,
        )?;
        let vertex = device.create_vertex_shader(&bytecode)?;
        let layout = device.create_input_layout(&elements, &vertex)?;
        if args[4] == 0 {
            return Ok(1);
        }
        self.output(
            host,
            args[4],
            Object::InputLayout(layout),
            Interface::InputLayout,
        )?;
        Ok(0)
    }

    pub(super) fn create_geometry_with_output(
        &mut self,
        host: &mut impl Host,
        device: &Device,
        args: Arguments<'_>,
    ) -> Result<u64> {
        args.count(9)?;
        if args[7] != 0 || !matches!(args.u32(6), 0 | u32::MAX) {
            return Err(Error::UNSUPPORTED);
        }
        let pointer_offset = memory::pointer_bytes(host);
        let tail = pointer_offset * 2;
        let stride = if pointer_offset == 4 { 16 } else { 24 };
        let count = args.u32(3) as usize;
        let num_strides = args.u32(5) as usize;
        if !(1..=128).contains(&count) || !(1..=4).contains(&num_strides) {
            return Err(Error::INVALID_ARGUMENT);
        }
        let records = memory::read_vec(host, args[2], count * stride)?;
        let names = records
            .chunks_exact(stride)
            .map(|record| {
                let name = memory::at_pointer(host, record, pointer_offset);
                (name != 0).then(|| string(host, name)).transpose()
            })
            .collect::<Result<Vec<_>>>()?;
        let mut declarations = Vec::with_capacity(count);
        for (record, name) in records.chunks_exact(stride).zip(&names) {
            if memory::at_u32(record, 0) != 0 {
                return Err(Error::UNSUPPORTED);
            }
            declarations.push(StreamOutputElement {
                semantic: name.as_deref(),
                semantic_index: memory::at_u32(record, tail),
                first_component: record[tail + 4],
                components: record[tail + 5],
                output_slot: record[tail + 6],
            });
        }
        let strides = memory::read_vec(host, args[4], num_strides * 4)?
            .as_chunks::<4>()
            .0
            .iter()
            .copied()
            .map(u32::from_le_bytes)
            .collect::<Vec<_>>();
        let bytecode = memory::read_vec(
            host,
            args[0],
            usize::try_from(args[1]).map_err(|_| Error::INVALID_ARGUMENT)?,
        )?;
        let geometry = device.create_geometry_shader_with_stream_output(
            &bytecode,
            &declarations,
            &strides,
            args.u32(6) == 0,
        )?;
        self.output_shader(host, args[8], Shader::Geometry(geometry))
    }

    pub(super) fn input_layout(
        &self,
        host: &impl Host,
        address: u64,
    ) -> Result<Option<InputLayout>> {
        if address == 0 {
            return Ok(None);
        }
        match self.get(host, address, Interface::InputLayout)? {
            Object::InputLayout(layout) => Ok(Some(layout)),
            _ => Err(Error::INVALID_ARGUMENT),
        }
    }
}

fn string(host: &impl Host, address: u64) -> Result<String> {
    let mut result = Vec::new();
    for offset in 0..=255 {
        let [byte] = memory::read::<1>(host, address.checked_add(offset).ok_or(super::POINTER)?)?;
        if byte == 0 {
            return String::from_utf8(result).map_err(|_| Error::INVALID_ARGUMENT);
        }
        result.push(byte);
    }
    Err(Error::INVALID_ARGUMENT)
}

fn vertex_format(format: u32) -> Result<VertexFormat> {
    use VertexFormat::*;
    Ok(match format {
        2 => Float4,
        3 => Uint4,
        4 => Sint4,
        6 => Float3,
        7 => Uint3,
        8 => Sint3,
        14 => Sint16x4,
        13 => Snorm16x4,
        16 => Float2,
        17 => Uint2,
        18 => Sint2,
        28 => Unorm8x4,
        30 => Uint8x4,
        37 => Snorm16x2,
        38 => Sint16x2,
        41 => Float1,
        42 => Uint1,
        43 => Sint1,
        _ => return Err(Error::UNSUPPORTED),
    })
}
