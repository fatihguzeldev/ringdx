//! Effect inputs are rewritable, including cyclic links. A device owns a weak
//! reference to an arena. External effect handles root its reachable subgraphs;
//! links between nodes never keep the arena alive by themselves.
use super::*;
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    rc::Weak,
};
mod metadata;
pub use metadata::{Metadata, Properties};
mod plan;
mod properties;
mod registry;
mod render;
use properties::Property;
pub use properties::Value;
pub use registry::Kind;
pub(super) use render::Publication;

#[derive(Clone)]
pub struct Effect(Rc<Root>);

#[derive(Clone)]
pub enum Input {
    Bitmap(Bitmap),
    Effect(Effect),
}

type Id = u64;
struct Root {
    device: Device,
    graph: Rc<Graph>,
    id: Id,
}
#[derive(Default)]
pub(super) struct Graph {
    nodes: RefCell<HashMap<Id, Node>>,
    generation: Cell<u64>,
    saved: RefCell<HashMap<Id, render::Cached>>,
    colors: color::ColorCache,
}

enum Link {
    Bitmap(Bitmap),
    Node(Id),
}
struct Node {
    root: Weak<Root>,
    inputs: Vec<Option<Link>>,
    kind: Kind,
    properties: Vec<Property>,
    invalid: Cell<Option<Rect>>,
    generation: u64,
    precision: u32,
    cached: bool,
}

impl Node {
    fn links(&self) -> impl Iterator<Item = Id> + '_ {
        self.inputs.iter().filter_map(|link| match link {
            Some(Link::Node(id)) => Some(*id),
            _ => None,
        })
    }
}

impl Graph {
    fn advance(&self) -> u64 {
        let id = self
            .generation
            .get()
            .checked_add(1)
            .expect("effect generation exhausted");
        self.generation.set(id);
        id
    }
    fn collect(&self) {
        let mut nodes = self.nodes.borrow_mut();
        let mut pending: Vec<_> = nodes
            .iter()
            .filter_map(|(&id, n)| (n.root.strong_count() != 0).then_some(id))
            .collect();
        if pending.len() == nodes.len() {
            return;
        }
        let mut live = HashSet::new();
        while let Some(id) = pending.pop() {
            if live.insert(id) {
                pending.extend(nodes[&id].links());
            }
        }
        nodes.retain(|id, _| live.contains(id));
        self.saved.borrow_mut().retain(|id, _| live.contains(id));
    }
    // Iterative postorder bounds stack usage even for deep guest graphs.
    fn order(&self, id: Id) -> Result<Vec<Id>> {
        let nodes = self.nodes.borrow();
        let mut order = Vec::new();
        let mut visiting = HashSet::new();
        let mut complete = HashSet::new();
        let mut pending = vec![(id, false)];
        while let Some((id, visited)) = pending.pop() {
            if visited {
                visiting.remove(&id);
                complete.insert(id);
                order.push(id);
            } else if !complete.contains(&id) {
                if !visiting.insert(id) {
                    return Err(Error::CYCLIC_GRAPH);
                }
                pending.push((id, true));
                pending.extend(nodes[&id].links().map(|child| (child, false)));
            }
        }
        if order
            .iter()
            .any(|id| nodes[id].inputs.iter().any(Option::is_none))
        {
            return Err(Error::INVALID_GRAPH);
        }
        Ok(order)
    }
}

impl Drop for Root {
    fn drop(&mut self) {
        self.graph.collect();
    }
}

impl Device {
    pub fn create_effect(&self, kind: Kind) -> Effect {
        let graph = self.effect_graph();
        let root = Rc::new(Root {
            id: graph.advance(),
            graph: graph.clone(),
            device: self.clone(),
        });
        graph.nodes.borrow_mut().insert(
            root.id,
            Node {
                root: Rc::downgrade(&root),
                kind,
                properties: kind.defaults(),
                invalid: Cell::new(None),
                inputs: (0..kind.initial_inputs()).map(|_| None).collect(),
                generation: root.id,
                cached: false,
                precision: 0,
            },
        );
        Effect(root)
    }
}

pub const CACHED: u32 = 0x80000006;
pub const PRECISION: u32 = 0x80000007;
pub const MIN_INPUTS: u32 = 0x80000008;
pub const MAX_INPUTS: u32 = 0x80000009;

impl Effect {
    pub(crate) fn weak_native(&self) -> std::rc::Weak<dyn std::any::Any> {
        Rc::<Root>::downgrade(&self.0)
    }
    fn node(&self) -> std::cell::Ref<'_, Node> {
        std::cell::Ref::map(self.0.graph.nodes.borrow(), |nodes| &nodes[&self.0.id])
    }
    fn edit(&self, edit: impl FnOnce(&mut Node) -> Result<()>) -> Result<()> {
        let mut nodes = self.0.graph.nodes.borrow_mut();
        let node = nodes.get_mut(&self.0.id).unwrap();
        edit(node)?;
        node.generation = self.0.graph.advance();
        Ok(())
    }

    pub fn device(&self) -> &Device {
        &self.0.device
    }
    pub fn same_object(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
    pub fn kind(&self) -> Kind {
        self.node().kind
    }
    pub fn input_count(&self) -> u32 {
        self.node().inputs.len() as u32
    }
    pub fn set_input_count(&self, count: u32) -> Result<()> {
        if !self.kind().input_range().contains(&count) {
            return Err(Error::INVALID_ARGUMENT);
        }
        if count > 65536 {
            return Err(Error::OUT_OF_MEMORY);
        }
        let shrink = count < self.input_count();
        self.edit(|n| {
            n.inputs.resize_with(count as usize, || None);
            Ok(())
        })?;
        if shrink {
            self.0.graph.collect()
        }
        Ok(())
    }

    pub fn input(&self, index: u32) -> Option<Input> {
        let mut nodes = self.0.graph.nodes.borrow_mut();
        let id = match nodes[&self.0.id].inputs.get(index as usize)?.as_ref()? {
            Link::Bitmap(b) => return Some(Input::Bitmap(b.clone())),
            Link::Node(id) => *id,
        };
        let node = nodes.get_mut(&id).unwrap();
        let root = node.root.upgrade().unwrap_or_else(|| {
            let root = Rc::new(Root {
                id,
                graph: self.0.graph.clone(),
                device: self.device().clone(),
            });
            node.root = Rc::downgrade(&root);
            root
        });
        Some(Input::Effect(Self(root)))
    }
    pub fn set_input(&self, index: u32, input: Option<&Input>) -> Result<()> {
        let link = match input {
            None => None,
            Some(Input::Effect(e)) => {
                self.device().validate(e.device())?;
                Some(Link::Node(e.0.id))
            }
            Some(Input::Bitmap(b)) => {
                self.device().validate(b.device())?;
                Some(Link::Bitmap(b.clone()))
            }
        };
        let mut detached = false;
        self.edit(|n| {
            let slot = n
                .inputs
                .get_mut(index as usize)
                .ok_or(Error::INVALID_ARGUMENT)?;
            detached = matches!(slot, Some(Link::Node(_)));
            *slot = link;
            Ok(())
        })?;
        if detached {
            self.0.graph.collect();
        }
        Ok(())
    }
    pub fn property_count(&self) -> u32 {
        self.node().properties.len() as u32
    }
    pub fn property_name(&self, index: u32) -> Result<String> {
        if let Some(name) = metadata::builtin_name(index) {
            return Ok(name.into());
        }
        self.node()
            .properties
            .get(index as usize)
            .map(|p| p.name.clone())
            .ok_or(Error::INVALID_PROPERTY)
    }
    pub fn property_index(&self, name: &str) -> Option<u32> {
        if let Some(index) = metadata::builtin_index(name) {
            return Some(index);
        }
        self.node()
            .properties
            .iter()
            .position(|p| p.name == name)
            .map(|i| i as u32)
    }
    pub fn value(&self, index: u32) -> Result<Value> {
        let n = self.node();
        Ok(match index {
            CACHED => Value::Bool(n.cached),
            PRECISION => Value::Enum(n.precision),
            i if i >= 0x80000000 => n
                .kind
                .builtin(i, n.inputs.len() as u32)
                .ok_or(Error::INVALID_PROPERTY)?,
            _ => n
                .properties
                .get(index as usize)
                .ok_or(Error::INVALID_PROPERTY)?
                .value
                .clone(),
        })
    }
    pub fn set_value(&self, index: u32, value: Value) -> Result<()> {
        self.edit(|n| {
            match (index, value) {
                (CACHED, Value::Bool(cache)) => n.cached = cache,
                (PRECISION, Value::Enum(precision)) => {
                    if !matches!(precision, 0 | 1 | 4) {
                        return Err(Error::UNSUPPORTED);
                    }
                    n.precision = precision;
                }
                (i, value) => {
                    let p = n
                        .properties
                        .get_mut(i as usize)
                        .ok_or(Error::INVALID_PROPERTY)?;
                    p.check(self.device(), &value)?;
                    p.value = value;
                }
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests;
