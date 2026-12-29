//! Runtime-owned PSOs. A resident link can be reused on the same device.
//! On reopen the backend still owns compilation, and persisted data cannot
//! substitute for a currently supplied root, bytecode or input declaration.
use super::*;
use api::root::{Pipeline, Signature};
use std::{collections::HashMap, rc::Weak};

mod source;
pub(super) use source::Source;

/// One complete validated descriptor, including all shader bytecode.
#[derive(Clone)]
pub struct ShaderCacheRecord {
    index: u64,
    bytes: Rc<Vec<u8>>,
}
impl ShaderCacheRecord {
    pub fn key(&self) -> u64 {
        self.index
    }
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
}

/// The host scopes this store to the application origin. Change the backend
/// identifier whenever its device or compiler compatibility contract changes.
pub trait ShaderCache {
    fn backend(&self) -> [u8; 16];
    /// A missing, truncated or larger record is a miss. Do not load more
    /// than the requested byte count.
    fn read(&self, key: u64, size: usize) -> Result<Option<Vec<u8>>>;
    /// Install the entire batch in one origin transaction. On failure every
    /// previous record must remain readable. Never expose staged bytes.
    fn commit(&self, records: &[ShaderCacheRecord]) -> Result<()>;
}

#[derive(Default)]
pub(super) struct Cache {
    #[cfg(test)]
    compilations: usize,
    resident: HashMap<u64, Weak<Compiled>>,
    transaction: Option<Transaction>,
}

struct Transaction {
    backend: [u8; 16],
    records: Vec<ShaderCacheRecord>,
}

struct Compiled {
    device: api::Device,
    pipeline: Rc<Pipeline>,
    record: ShaderCacheRecord,
}

pub(in crate::direct3d11::abi) struct Linked {
    // GetRootSignature must retain the caller's identity even on a hit
    // for a structurally equivalent root from a different object.
    pub(super) root: Rc<Signature>,
    compiled: Rc<Compiled>,
}

impl Linked {
    pub(super) fn blob(&self) -> &[u8] {
        self.compiled.record.bytes()
    }
    pub(super) fn pipeline(&self) -> Rc<Pipeline> {
        self.compiled.pipeline.clone()
    }
}

impl Cache {
    pub(super) fn link(
        &mut self,
        h: &impl Host,
        device: &api::Device,
        root: Rc<Signature>,
        source: Source<'_>,
        cached: Option<&[u8]>,
    ) -> Result<Linked> {
        device.check_live()?;
        let backend = h.d3d12_shader_cache().map_or([0; 16], ShaderCache::backend);
        let record = source.record(device, &root, backend)?;
        if let Some(bytes) = cached {
            source::validate_blob(h, bytes, &record)?;
        }
        if let Some(compiled) = self.resident.get(&record.index).and_then(Weak::upgrade)
            && device.same_object(&compiled.device)
            && compiled.record.bytes == record.bytes
            && compiled.pipeline.root_signature() == root
        {
            return Ok(Linked { root, compiled });
        }
        #[cfg(test)]
        {
            self.compilations += 1;
        }
        let pipeline = source.compile(device, root.clone())?;
        if self.resident.len() == self.resident.capacity() {
            self.resident.retain(|_, entry| entry.strong_count() != 0);
            self.resident
                .try_reserve(1)
                .map_err(|_| Error::OUT_OF_MEMORY)?;
        }
        let compiled = Rc::new(Compiled {
            pipeline,
            device: device.clone(),
            record,
        });
        self.resident
            .insert(compiled.record.index, Rc::downgrade(&compiled));
        Ok(Linked { root, compiled })
    }

    pub(super) fn stage(&mut self, h: &impl Host, programs: &[Linked]) -> Result<()> {
        if programs.is_empty() {
            return Ok(());
        }
        let Some(store) = h.d3d12_shader_cache() else {
            return if self.transaction.is_none() {
                Ok(())
            } else {
                Err(Error::UNSUPPORTED)
            };
        };
        let mut pending = Vec::<ShaderCacheRecord>::new();
        for linked in programs {
            let record = &linked.compiled.record;
            if store.backend() != record.bytes[16..32] {
                return Err(source::VERSION_MISMATCH);
            }
            if pending
                .iter()
                .any(|r| r.index == record.index && r.bytes == record.bytes)
                || self.transaction.as_ref().is_some_and(|t| {
                    t.records
                        .iter()
                        .any(|r| r.index == record.index && r.bytes == record.bytes)
                })
            {
                continue;
            }
            if store.read(record.index, record.bytes.len())?.as_deref() != Some(record.bytes()) {
                pending.push(record.clone());
            }
        }
        if let Some(transaction) = &mut self.transaction {
            if transaction.backend != store.backend() {
                return Err(source::VERSION_MISMATCH);
            }
            transaction.records.extend(pending);
        } else if !pending.is_empty() {
            store.commit(&pending)?;
        }
        Ok(())
    }
}

impl Process {
    #[cfg(test)]
    pub(in crate::direct3d11::abi) fn pipeline_compilations(&self) -> usize {
        self.explicit.cache.compilations
    }

    /// Group subsequent PSO and state-object creations for one atomic write.
    /// Without an explicit transaction each complete creation is a batch.
    pub fn begin_shader_cache_transaction(&mut self, h: &impl Host) -> Result<()> {
        let tx = &mut self.explicit.cache.transaction;
        if tx.is_some() {
            return Err(Error::INVALID_CALL);
        }
        let backend = h.d3d12_shader_cache().ok_or(Error::UNSUPPORTED)?.backend();
        *tx = Some(Transaction {
            backend,
            records: Vec::new(),
        });
        Ok(())
    }
    /// A failed commit leaves the transaction available for retry or rollback.
    pub fn commit_shader_cache_transaction(&mut self, h: &impl Host) -> Result<()> {
        let tx = self
            .explicit
            .cache
            .transaction
            .as_ref()
            .ok_or(Error::INVALID_CALL)?;
        let store = h.d3d12_shader_cache().ok_or(Error::UNSUPPORTED)?;
        if tx.backend != store.backend() {
            return Err(source::VERSION_MISMATCH);
        }
        if !tx.records.is_empty() {
            store.commit(&tx.records)?;
        }
        self.explicit.cache.transaction = None;
        Ok(())
    }
    pub fn rollback_shader_cache_transaction(&mut self) -> Result<()> {
        self.explicit
            .cache
            .transaction
            .take()
            .ok_or(Error::INVALID_CALL)?;
        Ok(())
    }
}
