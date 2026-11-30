use std::sync::{Arc, OnceLock};

/// A GPU timestamp issue owns its completion independently of subsequent uses of the same API query.
#[derive(Clone, Debug, Default)]
pub struct Timestamp(Arc<OnceLock<Option<u64>>>);

impl Timestamp {
    pub fn result(&self) -> Option<Option<u64>> {
        self.0.get().copied()
    }

    pub fn complete(&self, value: Option<u64>) {
        let _ = self.0.set(value);
    }
}
