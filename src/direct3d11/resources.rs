use super::{Device, Error, FeatureLevel, ImmediateContext, Result};
use std::{cell::RefCell, ops::BitOr, rc::Rc};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BufferBind(pub u32);

impl BufferBind {
    pub const VERTEX: Self = Self(1);
    pub const INDEX: Self = Self(2);
    pub const CONSTANT: Self = Self(4);

    pub fn contains(self, flags: Self) -> bool {
        self.0 & flags.0 == flags.0
    }
}

impl BitOr for BufferBind {
    type Output = Self;

    fn bitor(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BufferUsage {
    Default,
    Immutable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BufferDesc {
    pub byte_width: u32,
    pub bind: BufferBind,
    pub usage: BufferUsage,
}

pub(super) struct BufferStorage {
    pub(super) desc: BufferDesc,
    pub(super) bytes: RefCell<Rc<[u8]>>,
}

#[derive(Clone)]
pub struct Buffer(pub(super) Device, pub(super) Rc<BufferStorage>);

impl Buffer {
    pub fn desc(&self) -> BufferDesc {
        self.1.desc
    }

    pub fn device(&self) -> Device {
        self.0.clone()
    }

    pub fn same_object(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.1, &other.1)
    }
}

impl Device {
    pub fn create_buffer(&self, desc: BufferDesc, initial: Option<&[u8]>) -> Result<Buffer> {
        self.dxgi_device().check_live()?;
        if desc.byte_width == 0 || desc.bind.0 == 0 {
            return Err(Error::INVALID_ARGUMENT);
        }
        if self
            .feature_level()
            .is_some_and(|level| level <= FeatureLevel::Level9_3)
            && desc.bind.0.count_ones() != 1
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        if desc.bind.contains(BufferBind::CONSTANT) {
            if desc.bind != BufferBind::CONSTANT
                || desc.byte_width > 65_536
                || !desc.byte_width.is_multiple_of(16)
            {
                return Err(Error::INVALID_ARGUMENT);
            }
        } else if !(BufferBind::VERTEX | BufferBind::INDEX).contains(desc.bind) {
            return Err(Error::UNSUPPORTED);
        }
        if u64::from(desc.byte_width) > self.context_state().limits.buffer_bytes {
            return Err(Error::UNSUPPORTED);
        }
        if desc.usage == BufferUsage::Immutable && initial.is_none() {
            return Err(Error::INVALID_ARGUMENT);
        }
        let bytes = copy_contents(desc.byte_width, initial)?;
        Ok(Buffer(
            self.clone(),
            Rc::new(BufferStorage {
                desc,
                bytes: RefCell::new(bytes),
            }),
        ))
    }
}

impl ImmediateContext {
    pub fn update_buffer(&self, buffer: &Buffer, bytes: &[u8]) -> Result<()> {
        self.0.dxgi_device().check_live()?;
        if !self.0.same_object(&buffer.0) || buffer.desc().usage != BufferUsage::Default {
            return Err(Error::INVALID_ARGUMENT);
        }
        let replacement = copy_contents(buffer.desc().byte_width, Some(bytes))?;
        *buffer.1.bytes.borrow_mut() = replacement;
        self.0.context_state().buffer_updated(&buffer.1);
        Ok(())
    }
}

fn copy_contents(count: u32, initial: Option<&[u8]>) -> Result<Rc<[u8]>> {
    let count = count as usize;
    let initial = initial
        .map(|source| source.get(..count).ok_or(Error::INVALID_ARGUMENT))
        .transpose()?;
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(count)
        .map_err(|_| Error::OUT_OF_MEMORY)?;
    if let Some(initial) = initial {
        bytes.extend_from_slice(initial);
    } else {
        bytes.resize(count, 0);
    }
    Ok(bytes.into())
}
