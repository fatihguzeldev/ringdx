use super::{
    ClassInstance, ClassLinkage, Host, Interface, NOT_IMPLEMENTED, Object, Process, Result, Value,
    Write,
    memory::{self, Arguments},
    shaders::string,
};

impl Process {
    pub(super) fn class_linkage_call(
        &mut self,
        host: &mut impl Host,
        linkage: ClassLinkage,
        slot: u32,
        args: Arguments<'_>,
    ) -> Result<u64> {
        let (instance, output) = match slot {
            3 => return self.child_device(host, args, linkage.device()),
            7 => {
                args.count(3)?;
                memory::validate_output(host, args[2], memory::pointer_bytes(host))?;
                (
                    linkage.get_class_instance(&string(host, args[0])?, args.u32(1))?,
                    args[2],
                )
            }
            8 => {
                args.count(6)?;
                memory::validate_output(host, args[5], memory::pointer_bytes(host))?;
                (
                    linkage.create_class_instance(
                        &string(host, args[0])?,
                        args.u32(1),
                        args.u32(2),
                        args.u32(3),
                        args.u32(4),
                    )?,
                    args[5],
                )
            }
            _ => return Err(NOT_IMPLEMENTED),
        };
        self.output(
            host,
            output,
            Object::ClassInstance(instance),
            Interface::ClassInstance,
        )?;
        Ok(0)
    }

    pub(super) fn class_instance_call(
        &mut self,
        host: &mut impl Host,
        instance: ClassInstance,
        slot: u32,
        args: Arguments<'_>,
    ) -> Result<u64> {
        match slot {
            3 => self.child_device(host, args, instance.device()),
            7 => {
                args.count(1)?;
                self.output(
                    host,
                    args[0],
                    Object::ClassLinkage(instance.class_linkage()),
                    Interface::ClassLinkage,
                )?;
                Ok(0)
            }
            8 => {
                args.count(1)?;
                let desc = instance.desc();
                let words = [
                    desc.instance_id,
                    desc.instance_index,
                    desc.type_id,
                    desc.constant_buffer,
                    desc.base_constant_buffer_offset,
                    desc.base_texture,
                    desc.base_sampler,
                    u32::from(desc.created),
                ];
                memory::bytes(host, args[0], words.map(u32::to_le_bytes).as_flattened())
            }
            9 | 10 => {
                args.count(2)?;
                let name = instance.instance_name().map_or("", |name| {
                    if slot == 9 {
                        name
                    } else {
                        instance.type_name()
                    }
                });
                write_name(host, args[0], args[1], name)
            }
            _ => Err(NOT_IMPLEMENTED),
        }
    }
}

fn write_name(host: &mut impl Host, output: u64, size: u64, name: &str) -> Result<u64> {
    let pointer_bytes = memory::pointer_bytes(host);
    let required = ((name.len() + 1) as u64).to_le_bytes();
    memory::span(host, size, pointer_bytes)?;
    let written_size = Write {
        address: size,
        value: Value::Bytes(&required[..pointer_bytes]),
    };
    if output == 0 {
        host.publish(&[written_size])?;
        return Ok(0);
    }
    let capacity = memory::pointer(host, size)?;
    let length = (name.len() + 1).min(capacity as usize);
    if length == 0 {
        host.publish(&[written_size])?;
        return Ok(0);
    }
    memory::span(host, output, length)?;
    let mut text = name.as_bytes()[..length - 1].to_vec();
    text.push(0);
    host.publish(&[
        Write {
            address: output,
            value: Value::Bytes(&text),
        },
        written_size,
    ])?;
    Ok(0)
}
