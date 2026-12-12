use crate::graphics::modern::{BufferMemory, Predicate, StreamOutputQueryScope};

/// Draw and dispatch capture only scopes active at their command-list position.
#[derive(Default)]
pub(super) struct Active {
    pub counts: Vec<BufferMemory>,
    pub binary: Vec<BufferMemory>,
    pub pipeline: Vec<BufferMemory>,
    pub streams: Vec<StreamOutputQueryScope>,
    pub predicate: Option<Predicate>,
}
