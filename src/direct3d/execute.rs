mod decode;
mod replay;
use super::Direct3dError as E;
pub use decode::{ExecuteData, ExecuteFault, ExecuteStatus, MAX_EXECUTE_BYTES};
use decode::{ExecutePlan, decode, scan};
use replay::Execution;
pub use replay::PickRecord;
use std::{
    cell::{Cell, OnceCell},
    sync::Arc,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExecuteRuntime {
    DirectX2,
    DirectX3,
    DirectX7,
}

#[derive(Clone, Copy, Default)]
pub struct DecodeStatistics {
    pub hits: u64,
    pub decodes: u64,
}

pub struct ExecuteBuffer {
    stats: Cell<DecodeStatistics>,
    pub(super) owner: Option<u32>,
    pub(super) runtime: ExecuteRuntime,
    bytes: Vec<u8>,
    data: ExecuteData,
    locked: bool,
    plan: OnceCell<Arc<ExecutePlan>>,
    pending: Option<(u32, u32, u32, Execution)>,
}
impl ExecuteBuffer {
    pub fn new(size: usize) -> super::Result<Self> {
        if size == 0 || size > MAX_EXECUTE_BYTES {
            return Err(E::INVALID_PARAMETERS);
        }
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(size)
            .map_err(|_| E::OUT_OF_MEMORY)?;
        bytes.resize(size, 0);
        Ok(Self {
            stats: Cell::default(),
            owner: None,
            runtime: ExecuteRuntime::DirectX7,
            bytes,
            data: ExecuteData::default(),
            locked: false,
            plan: OnceCell::new(),
            pending: None,
        })
    }
    pub fn lock(&mut self) -> super::Result<&mut [u8]> {
        if self.locked {
            return Err(E::EXECUTE_LOCKED);
        }
        self.locked = true;
        self.plan.take();
        self.pending = None;
        Ok(&mut self.bytes)
    }
    pub fn unlock(&mut self) -> super::Result<()> {
        if !self.locked {
            return Err(E::EXECUTE_NOT_LOCKED);
        }
        self.locked = false;
        Ok(())
    }
    pub fn set_data(&mut self, data: ExecuteData) -> super::Result<()> {
        if self.locked {
            return Err(E::EXECUTE_LOCKED);
        }
        data.validate(self.bytes.len())
            .map_err(|_| E::INVALID_PARAMETERS)?;
        self.data = data;
        self.plan.take();
        self.pending = None;
        Ok(())
    }
    pub fn data(&self) -> ExecuteData {
        self.data
    }
    pub fn decode_statistics(&self) -> DecodeStatistics {
        self.stats.get()
    }
    fn decoded(&self) -> Result<Arc<ExecutePlan>, ExecuteFault> {
        if self.locked {
            return Err(ExecuteFault {
                offset: self.data.instruction_offset,
            });
        }
        let mut stats = self.stats.get();
        if let Some(plan) = self.plan.get() {
            stats.hits += 1;
            self.stats.set(stats);
            return Ok(plan.clone());
        }
        let plan = decode(&self.bytes, self.data)?;
        stats.decodes += 1;
        self.stats.set(stats);
        let _ = self.plan.set(plan.clone());
        Ok(plan)
    }
    pub fn validate(&self) -> Result<(), ExecuteFault> {
        self.decoded().map(|_| ())
    }
    /// The original DirectX 2 debugger reports offsets relative to the entire
    /// buffer. Later SDKs leave this public method unimplemented.
    pub fn validate_native(
        &mut self,
        offset: Option<&mut u32>,
        callback: Option<&mut ValidateCallback<'_>>,
        reserved: u32,
    ) -> super::Result<()> {
        if self.runtime != ExecuteRuntime::DirectX2 {
            return Err(E::UNSUPPORTED);
        }
        if reserved != 0 || (offset.is_none() && callback.is_none()) {
            return Err(E::INVALID_PARAMETERS);
        }
        if self.locked {
            return Err(E::EXECUTE_LOCKED);
        }
        if self.plan.get().is_some() {
            return Ok(());
        }
        let mut faults = Vec::new();
        if let Err(bad_layout) = self.data.validate(self.bytes.len()) {
            faults.push(bad_layout.offset);
        } else {
            let base = self.data.instruction_offset;
            let plan = scan(&self.bytes, self.data, |error| {
                faults.push(base + error.offset);
                Ok(())
            });
            match plan {
                Ok(plan) if faults.is_empty() => {
                    let _ = self.plan.set(plan);
                    return Ok(());
                }
                Ok(_) => {}
                Err(error) => faults.push(base + error.offset),
            }
        }
        faults.sort_unstable();
        faults.dedup();
        // Callbacks may lock, replace or release the original buffer. Each
        // diagnostic still refers to the generation accepted by this call.
        if let Some(callback) = callback {
            for location in faults {
                if !callback(self, location) {
                    break;
                }
            }
        } else if let Some(out) = offset {
            *out = faults[0];
        }
        Err(E::INVALID_PARAMETERS)
    }
    pub fn optimize(&self) -> Result<(), ExecuteFault> {
        self.validate()
    }
}

pub type ValidateCallback<'a> = dyn FnMut(&mut ExecuteBuffer, u32) -> bool + 'a;
