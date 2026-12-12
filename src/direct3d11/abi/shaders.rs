use super::{
    ClassInstance, ClassLinkage, ContextMethod, DeviceMethod, Error, Host, Interface, Object,
    Process, Result, Value, Write,
    memory::{self, Arguments},
};
use crate::direct3d11::{
    ComputeShader, Device, DomainShader, GeometryShader, HullShader, InputElement, InputLayout,
    PixelShader, StreamOutputElement, VertexShader,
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
                let linkage = self.shader_linkage(host, args[2], args[3])?;
                let bytecode = memory::read_vec(host, args[0], usize::try_from(args[1]).map_err(|_| Error::INVALID_ARGUMENT)?)?;
                let shader = match method {
                    $(DeviceMethod::$create_slot => Shader::$stage(device.$create(&bytecode, linkage.as_ref())?),)+
                    _ => unreachable!(),
                };
                self.output_shader(host, args[3], shader)
            }

            pub(super) fn bind_shader(
                &self, host: &impl Host, context: &Object, method: ContextMethod,
                args: Arguments<'_>,
            ) -> Result<u64> {
                args.count(3)?;
                let instances = self.read_class_instances(host, args[1], args.u32(2))?;
                match method {
                    $(ContextMethod::$set_slot => {
                        let shader = if args[0] == 0 || instances.is_none() {
                            None
                        } else {
                            let Object::Shader(Shader::$stage(shader)) = self.get(host, args[0], Interface::$handle)? else {
                                return Err(Error::INVALID_ARGUMENT);
                            };
                            Some(shader)
                        };
                        let instances = instances.as_deref().unwrap_or_default();
                        match context {
                            Object::Immediate(ctx) => ctx.$set(shader.as_ref(), instances)?,
                            Object::Deferred(ctx) => ctx.borrow_mut().$set(shader.as_ref(), instances)?,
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
                let (shader, stage) = match method {
                    $(ContextMethod::$get_slot => (context.$get().map(Shader::$stage), crate::shaders::dxbc::ResourceStage::$stage),)+
                    _ => unreachable!(),
                };
                self.output_shader_state(host, args, shader, &context.shader_classes(stage))
            }
        }
    };
}

shader_handles! {
    (Vertex, VertexShader, create_vertex_shader_with_linkage, set_vertex_shader_classes, vertex_shader, CreateVertexShader, VSSetShader, VSGetShader),
    (Pixel, PixelShader, create_pixel_shader_with_linkage, set_pixel_shader_classes, pixel_shader, CreatePixelShader, PSSetShader, PSGetShader),
    (Geometry, GeometryShader, create_geometry_shader_with_linkage, set_geometry_shader_classes, geometry_shader, CreateGeometryShader, GSSetShader, GSGetShader),
    (Hull, HullShader, create_hull_shader_with_linkage, set_hull_shader_classes, hull_shader, CreateHullShader, HSSetShader, HSGetShader),
    (Domain, DomainShader, create_domain_shader_with_linkage, set_domain_shader_classes, domain_shader, CreateDomainShader, DSSetShader, DSGetShader),
    (Compute, ComputeShader, create_compute_shader_with_linkage, set_compute_shader_classes, compute_shader, CreateComputeShader, CSSetShader, CSGetShader),
}

impl Process {
    fn shader_linkage(
        &self,
        host: &impl Host,
        address: u64,
        output: u64,
    ) -> Result<Option<ClassLinkage>> {
        if output != 0 {
            memory::validate_output(host, output, memory::pointer_bytes(host))?;
        }
        if address == 0 {
            return Ok(None);
        }
        let Object::ClassLinkage(linkage) = self.get(host, address, Interface::ClassLinkage)?
        else {
            return Err(Error::INVALID_ARGUMENT);
        };
        Ok(Some(if output == 0 {
            linkage.validation_only()
        } else {
            linkage
        }))
    }

    fn read_class_instances(
        &self,
        host: &impl Host,
        address: u64,
        count: u32,
    ) -> Result<Option<Vec<ClassInstance>>> {
        if count == 0 {
            return Ok(Some(Vec::new()));
        }
        if count > 256 || address == 0 {
            return Ok(None);
        }
        let pointer = memory::pointer_bytes(host);
        let data = memory::read_vec(host, address, count as usize * pointer)?;
        let mut instances = Vec::with_capacity(count as usize);
        for index in 0..count as usize {
            let address = memory::at_pointer(host, &data, index * pointer);
            if address == 0 {
                return Ok(None);
            }
            let Object::ClassInstance(instance) =
                self.get(host, address, Interface::ClassInstance)?
            else {
                return Err(Error::INVALID_ARGUMENT);
            };
            instances.push(instance);
        }
        Ok(Some(instances))
    }

    fn output_shader_state(
        &mut self,
        host: &mut impl Host,
        args: Arguments<'_>,
        shader: Option<Shader>,
        instances: &[ClassInstance],
    ) -> Result<u64> {
        let capacity = if args[2] != 0 && args[1] != 0 {
            u32::from_le_bytes(memory::read(host, args[2])?) as usize
        } else {
            0
        };
        let written = capacity.min(instances.len());
        let pointer = memory::pointer_bytes(host);
        if written != 0 {
            memory::validate_output(host, args[1], written * pointer)?;
        }
        let count = (instances.len() as u32).to_le_bytes();
        let count = if args[2] != 0 {
            memory::validate_output(host, args[2], count.len())?;
            Some(Write {
                address: args[2],
                value: Value::Bytes(&count),
            })
        } else {
            None
        };
        let shader = (args[0] != 0).then(|| {
            let interface = shader
                .as_ref()
                .map_or(Interface::VertexShader, Shader::interface);
            (args[0], shader.map(Object::Shader), interface)
        });
        let instances = instances
            .iter()
            .take(written)
            .enumerate()
            .map(|(index, instance)| {
                (
                    args[1] + (index * pointer) as u64,
                    Some(Object::ClassInstance(instance.clone())),
                    Interface::ClassInstance,
                )
            });
        self.output_array_with(host, shader.into_iter().chain(instances), count)
    }

    pub(super) fn output_shader(
        &mut self,
        host: &mut impl Host,
        output: u64,
        shader: Shader,
    ) -> Result<u64> {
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
        let mut steps = Vec::with_capacity(count);
        for (record, name) in records.chunks_exact(stride).zip(&names) {
            let word = |offset| memory::at_u32(record, pointer + offset);
            let per_instance = match (word(16), word(20)) {
                (0, 0) => false,
                (1, _) => true,
                _ => return Err(Error::INVALID_ARGUMENT),
            };
            steps.push(word(20));
            elements.push(InputElement {
                semantic: name,
                semantic_index: word(0),
                format: crate::direct3d11::shader::vertex_format_for_dxgi(word(4))
                    .ok_or(Error::UNSUPPORTED)?,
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
        let vertex = match device.create_vertex_shader(&bytecode) {
            Err(Error::UNSUPPORTED)
                if crate::shaders::dxbc::read_class_linkage(&bytecode)
                    .map_err(crate::direct3d11::shader::shader_error)?
                    .is_some() =>
            {
                let temporary = device.create_class_linkage()?;
                device.create_vertex_shader_with_linkage(&bytecode, Some(&temporary))?
            }
            result => result?,
        };
        let layout = device.create_input_layout_with_step_rates(&elements, &steps, &vertex)?;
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
        let linkage = self.shader_linkage(host, args[7], args[8])?;
        let geometry = with_stream_output(
            host,
            args[2],
            args.u32(3),
            args[4],
            args.u32(5),
            args.u32(6),
            |declarations, strides, rasterized_stream| {
                let bytecode = memory::read_vec(
                    host,
                    args[0],
                    usize::try_from(args[1]).map_err(|_| Error::INVALID_ARGUMENT)?,
                )?;
                device.create_geometry_shader_with_streams_and_linkage(
                    &bytecode,
                    declarations,
                    strides,
                    rasterized_stream,
                    linkage.as_ref(),
                )
            },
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

pub(super) fn string(host: &impl Host, address: u64) -> Result<String> {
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

/// Both D3D11 and D3D12 use the native SO_DECLARATION_ENTRY layout.
/// Keep borrowed semantics alive until the typed shader owner has linked them.
pub(super) fn with_stream_output<T>(
    host: &impl Host,
    entries: u64,
    count: u32,
    stride_ptr: u64,
    num_strides: u32,
    rasterized: u32,
    link: impl FnOnce(&[(u8, StreamOutputElement<'_>)], &[u32], Option<u8>) -> Result<T>,
) -> Result<T> {
    let rasterized_stream = match rasterized {
        stream @ 0..=3 => Some(stream as u8),
        u32::MAX => None,
        _ => return Err(Error::INVALID_ARGUMENT),
    };
    let pointer_offset = memory::pointer_bytes(host);
    let tail = pointer_offset * 2;
    let stride = if pointer_offset == 4 { 16 } else { 24 };
    let count = count as usize;
    let num_strides = num_strides as usize;
    if count > 512 || num_strides > 4 {
        return Err(Error::INVALID_ARGUMENT);
    }
    let records = if count == 0 {
        Vec::new()
    } else {
        memory::read_vec(host, entries, count * stride)?
    };
    let names = records
        .chunks_exact(stride)
        .map(|record| {
            let name = memory::at_pointer(host, record, pointer_offset);
            (name != 0).then(|| string(host, name)).transpose()
        })
        .collect::<Result<Vec<_>>>()?;
    let mut declarations = Vec::with_capacity(count);
    for (record, name) in records.chunks_exact(stride).zip(&names) {
        let stream = memory::at_u32(record, 0);
        if stream >= 4 {
            return Err(Error::INVALID_ARGUMENT);
        }
        declarations.push((
            stream as u8,
            StreamOutputElement {
                semantic: name.as_deref(),
                semantic_index: memory::at_u32(record, tail),
                first_component: record[tail + 4],
                components: record[tail + 5],
                output_slot: record[tail + 6],
            },
        ));
    }
    let stride_bytes = if num_strides == 0 {
        Vec::new()
    } else {
        memory::read_vec(host, stride_ptr, num_strides * 4)?
    };
    let strides = stride_bytes
        .as_chunks::<4>()
        .0
        .iter()
        .copied()
        .map(u32::from_le_bytes)
        .collect::<Vec<_>>();
    link(&declarations, &strides, rasterized_stream)
}
