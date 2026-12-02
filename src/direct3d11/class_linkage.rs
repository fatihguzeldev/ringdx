use super::{Device, Error, FeatureLevel, Result, shader::shader_error};
use crate::shaders::dxbc;
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
};

#[derive(Clone)]
pub struct ClassLinkage(pub(super) Device, pub(super) Rc<Library>, Registration);

#[derive(Clone, Copy, Eq, PartialEq)]
enum Registration {
    Immediate,
    Validate,
}

#[derive(Clone)]
pub struct ClassInstance(pub(super) ClassLinkage, pub(super) Rc<Instance>);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ClassInstanceDesc {
    pub instance_id: u32,
    pub instance_index: u32,
    pub type_id: u32,
    pub constant_buffer: u32,
    pub base_constant_buffer_offset: u32,
    pub base_texture: u32,
    pub base_sampler: u32,
    pub created: bool,
}

#[derive(Default)]
pub(super) struct Library {
    types: RefCell<HashMap<String, u32>>,
    instances: RefCell<HashMap<String, HashMap<u32, Rc<Instance>>>>,
    named_count: Cell<usize>,
    next_instance: Cell<u32>,
}

pub(super) struct Instance {
    name: Option<String>,
    type_name: String,
    desc: ClassInstanceDesc,
}

pub(super) struct ShaderProgram<T> {
    pub(super) program: Rc<T>,
    classes: Option<ShaderClasses<T>>,
}

type VariantCompiler<T> = dyn Fn(&Device, &[u8]) -> Result<Rc<T>>;
type ShaderVariant<T> = (Box<[dxbc::ClassBinding]>, Rc<T>);

struct ShaderClasses<T> {
    library: Rc<Library>,
    metadata: dxbc::ClassLinkage,
    bytecode: Box<[u8]>,
    compile: Box<VariantCompiler<T>>,
    variants: RefCell<Vec<ShaderVariant<T>>>,
}

pub(super) struct BoundShader<T> {
    pub(super) original: Rc<ShaderProgram<T>>,
    pub(super) program: Rc<T>,
    instances: Option<Rc<[Rc<Instance>]>>,
}

impl<T> Clone for BoundShader<T> {
    fn clone(&self) -> Self {
        Self {
            original: self.original.clone(),
            program: self.program.clone(),
            instances: self.instances.clone(),
        }
    }
}

impl<T> BoundShader<T> {
    pub(super) fn same(&self, other: &Self) -> bool {
        if !Rc::ptr_eq(&self.original, &other.original) {
            return false;
        }
        match (&self.instances, &other.instances) {
            (None, None) => true,
            (Some(a), Some(b)) => {
                a.len() == b.len() && a.iter().zip(&**b).all(|(a, b)| Rc::ptr_eq(a, b))
            }
            _ => false,
        }
    }

    pub(super) fn instances(&self, device: &Device) -> Vec<ClassInstance> {
        let Some((classes, instances)) =
            self.original.classes.as_ref().zip(self.instances.as_ref())
        else {
            return Vec::new();
        };
        let linkage = ClassLinkage(
            device.clone(),
            classes.library.clone(),
            Registration::Immediate,
        );
        instances
            .iter()
            .map(|instance| ClassInstance(linkage.clone(), instance.clone()))
            .collect()
    }
}

impl<T> ShaderProgram<T> {
    pub(super) fn unlinked(program: Rc<T>) -> Rc<Self> {
        Rc::new(Self {
            program,
            classes: None,
        })
    }

    pub(super) fn create(
        device: &Device,
        bytecode: &[u8],
        linkage: Option<&ClassLinkage>,
        compile: impl Fn(&Device, &[u8]) -> Result<Rc<T>> + 'static,
    ) -> Result<Rc<Self>> {
        let Some(linkage) = linkage else {
            let program = compile(device, bytecode)?;
            return Ok(Self::unlinked(program));
        };
        if !linkage.0.same_object(device) {
            return Err(Error::INVALID_ARGUMENT);
        }
        let metadata = dxbc::read_class_linkage(bytecode).map_err(shader_error)?;
        let Some(metadata) = metadata else {
            let program = compile(device, bytecode)?;
            return Ok(Self::unlinked(program));
        };
        let defaults = metadata.default_bindings().ok_or(Error::INVALID_ARGUMENT)?;
        let lowered = dxbc::specialize_class_linkage(bytecode, &defaults).map_err(shader_error)?;
        let program = compile(device, &lowered)?;
        linkage.register_shader(&metadata)?;
        let classes = (!defaults.is_empty()).then(|| ShaderClasses {
            library: linkage.1.clone(),
            metadata,
            bytecode: bytecode.into(),
            compile: Box::new(compile),
            variants: RefCell::new(vec![(defaults.into_boxed_slice(), program.clone())]),
        });
        Ok(Rc::new(Self { program, classes }))
    }

    pub(super) fn bind(
        device: &Device,
        shader: Option<(&Device, &Rc<Self>)>,
        instances: &[ClassInstance],
    ) -> Result<Option<BoundShader<T>>> {
        device.dxgi_device().check_live()?;
        let Some((owner, source)) = shader else {
            return Ok(None);
        };
        if !device.same_object(owner) {
            return Err(Error::INVALID_ARGUMENT);
        }
        let program = if let Some(classes) = &source.classes {
            if classes.metadata.interface_slot_count() as usize != instances.len() {
                return Ok(None);
            }
            let bindings = instances
                .iter()
                .enumerate()
                .map(|(slot, instance)| {
                    Rc::ptr_eq(&classes.library, &instance.0.1)
                        .then(|| instance.1.binding(&classes.metadata, slot as u32))
                        .flatten()
                })
                .collect::<Option<Vec<_>>>();
            let Some(bindings) = bindings else {
                return Ok(None);
            };
            let mut variants = classes.variants.borrow_mut();
            if let Some(index) = variants
                .iter()
                .position(|(key, _)| key.as_ref() == bindings)
            {
                let variant = variants.remove(index);
                let program = variant.1.clone();
                variants.push(variant);
                program
            } else {
                let bytecode = dxbc::specialize_class_linkage(&classes.bytecode, &bindings)
                    .map_err(shader_error)?;
                let program = (classes.compile)(device, &bytecode)?;
                if variants.len() >= 16 {
                    variants.remove(0);
                }
                variants.push((bindings.into_boxed_slice(), program.clone()));
                program
            }
        } else {
            if !instances.is_empty() {
                return Ok(None);
            }
            source.program.clone()
        };
        Ok(Some(BoundShader {
            original: source.clone(),
            program,
            instances: (!instances.is_empty()).then(|| {
                instances
                    .iter()
                    .map(|instance| instance.1.clone())
                    .collect()
            }),
        }))
    }
}

impl Device {
    pub fn create_class_linkage(&self) -> Result<ClassLinkage> {
        self.dxgi_device().check_live()?;
        if self
            .feature_level()
            .is_some_and(|level| level < FeatureLevel::Level11_0)
        {
            return Err(Error::UNSUPPORTED);
        }
        Ok(ClassLinkage(
            self.clone(),
            Rc::new(Library::default()),
            Registration::Immediate,
        ))
    }
}

impl ClassLinkage {
    pub fn device(&self) -> Device {
        self.0.clone()
    }

    pub fn same_object(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.1, &other.1)
    }

    pub fn create_class_instance(
        &self,
        type_name: &str,
        constant_buffer: u32,
        constant_vector: u32,
        texture: u32,
        sampler: u32,
    ) -> Result<ClassInstance> {
        self.0.dxgi_device().check_live()?;
        if type_name.is_empty()
            || constant_buffer >= super::context::CONSTANT_SLOTS as u32
            || constant_vector >= 4096
            || texture >= 128
            || sampler >= 16
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let mut types = self.1.types.borrow_mut();
        let type_id = types.len() as u32;
        if type_id >= 65_536 && !types.contains_key(type_name) {
            return Err(Error::OUT_OF_MEMORY);
        }
        let instance_id = self.1.next_instance.get();
        let next = instance_id.checked_add(1).ok_or(Error::OUT_OF_MEMORY)?;
        let type_id = *types.entry(type_name.to_owned()).or_insert(type_id);
        self.1.next_instance.set(next);
        Ok(ClassInstance(
            self.clone(),
            Rc::new(Instance {
                type_name: type_name.to_owned(),
                name: None,
                desc: ClassInstanceDesc {
                    instance_id,
                    instance_index: 0,
                    type_id,
                    constant_buffer,
                    base_constant_buffer_offset: constant_vector,
                    base_texture: texture,
                    base_sampler: sampler,
                    created: true,
                },
            }),
        ))
    }

    pub fn get_class_instance(&self, name: &str, index: u32) -> Result<ClassInstance> {
        self.0.dxgi_device().check_live()?;
        let instance = self
            .1
            .instances
            .borrow()
            .get(name)
            .and_then(|instances| instances.get(&index))
            .cloned()
            .ok_or(Error::INVALID_ARGUMENT)?;
        Ok(ClassInstance(self.clone(), instance))
    }

    pub(super) fn validation_only(self) -> Self {
        Self(self.0, self.1, Registration::Validate)
    }

    pub(super) fn register_shader(&self, metadata: &dxbc::ClassLinkage) -> Result<()> {
        let mut types = self.1.types.borrow_mut();
        let mut names = self.1.instances.borrow_mut();
        let additions = metadata
            .instances
            .iter()
            .filter(|instance| {
                names
                    .get(&instance.name)
                    .is_none_or(|instances| !instances.contains_key(&instance.index))
            })
            .count();
        let total = self.1.named_count.get() + additions;
        if total > 65_536
            || types.len()
                + metadata
                    .types
                    .iter()
                    .filter(|ty| !types.contains_key(&ty.name))
                    .count()
                > 65_536
        {
            return Err(Error::OUT_OF_MEMORY);
        }
        if self.2 == Registration::Validate {
            return Ok(());
        }
        for ty in &metadata.types {
            let id = types.len() as u32;
            types.entry(ty.name.clone()).or_insert(id);
        }
        for instance in &metadata.instances {
            let entries = names.entry(instance.name.clone()).or_default();
            entries.entry(instance.index).or_insert_with(|| {
                Rc::new(Instance {
                    name: Some(instance.name.clone()),
                    type_name: metadata.types[instance.type_id as usize].name.clone(),
                    desc: ClassInstanceDesc {
                        instance_id: 0,
                        instance_index: instance.index,
                        type_id: 0,
                        constant_buffer: 0,
                        base_constant_buffer_offset: 0,
                        base_texture: 127,
                        base_sampler: 15,
                        created: false,
                    },
                })
            });
        }
        self.1.named_count.set(total);
        Ok(())
    }
}

impl Instance {
    pub(super) fn binding(
        &self,
        metadata: &dxbc::ClassLinkage,
        slot: u32,
    ) -> Option<dxbc::ClassBinding> {
        let (type_id, offsets) = if let Some(name) = self.name.as_deref() {
            let matched = metadata.instances.iter().find(|instance| {
                instance.name == name && instance.index == self.desc.instance_index
            })?;
            (matched.type_id, matched.offsets)
        } else {
            let ty = metadata.types.iter().find(|ty| ty.name == self.type_name)?;
            let offsets = dxbc::ClassOffsets {
                constant_buffer: self.desc.constant_buffer,
                constant_vector: self.desc.base_constant_buffer_offset,
                texture: self.desc.base_texture,
                sampler: self.desc.base_sampler,
            };
            (ty.id, offsets)
        };
        metadata.table_for(slot, type_id)?;
        Some(dxbc::ClassBinding { type_id, offsets })
    }
}

impl ClassInstance {
    pub fn device(&self) -> Device {
        self.0.device()
    }

    pub fn class_linkage(&self) -> ClassLinkage {
        self.0.clone()
    }

    pub fn same_object(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.1, &other.1)
    }

    pub fn desc(&self) -> ClassInstanceDesc {
        self.1.desc
    }

    pub fn instance_name(&self) -> Option<&str> {
        self.1.name.as_deref()
    }

    pub fn type_name(&self) -> &str {
        &self.1.type_name
    }
}
