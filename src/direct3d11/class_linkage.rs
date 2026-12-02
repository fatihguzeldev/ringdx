use super::{Device, Error, FeatureLevel, Result};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
};

#[derive(Clone)]
pub struct ClassLinkage(pub(super) Device, pub(super) Rc<Library>);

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
    instances: RefCell<HashMap<(String, u32), Rc<Instance>>>,
    next_instance: Cell<u32>,
}

pub(super) struct Instance {
    name: Option<String>,
    type_name: String,
    desc: ClassInstanceDesc,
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
        Ok(ClassLinkage(self.clone(), Rc::new(Library::default())))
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
            .get(&(name.to_owned(), index))
            .cloned()
            .ok_or(Error::INVALID_ARGUMENT)?;
        Ok(ClassInstance(self.clone(), instance))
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
