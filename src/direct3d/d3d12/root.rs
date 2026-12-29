//! The RTS0 payload contains little-endian byte offsets relative to the part,
//! independently of the guest pointer width. Normalize it once at creation.
use super::{
    Buffer, CommandList, ComputePipeline, Device, Error, GraphicsPipeline, HeapType, QueueType,
    Result, ShaderTable,
};
use crate::graphics::modern::InputTopology;
use crate::shaders::dxbc::{
    self, BindingFile as File, Registers, ResourceStage as Stage, StorageAccess, StorageKind,
};
use std::{borrow::Cow, rc::Rc};

pub(super) mod heap;
mod indirect;
mod projection;
mod signature;
pub(crate) use indirect::Layout;
pub(super) use indirect::{Pending, Resolved, Transfer};
mod static_samplers;
pub(crate) use heap::{Descriptor, Heap, UavResource};
pub(crate) use signature::sampler;
pub(super) use static_samplers::StaticSamplers;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Constants(u32),
    Cbv,
    Srv,
    Uav,
    Table(bool),
}

#[derive(Debug, PartialEq)]
struct Parameter {
    kind: Kind,
}

#[derive(Debug, PartialEq)]
struct Region {
    file: File,
    visibility: u32,
    index: usize,
    space: u32,
    first: u32,
    count: u32,
    offset: u32,
    flags: u32,
}

impl Region {
    fn key(&self) -> (File, u32, u32, u32) {
        (self.file, self.space, self.visibility, self.first)
    }

    fn end(&self) -> u64 {
        if self.count == u32::MAX {
            1u64 << 32
        } else {
            u64::from(self.first) + u64::from(self.count)
        }
    }
}

#[derive(Debug)]
pub(crate) struct Signature {
    flags: u32,
    parameters: Vec<Parameter>,
    regions: Vec<Region>,
    samplers: Vec<Rc<static_samplers::Sampler>>,
    serialized: Vec<u8>,
}

// Different RTS0 versions or offsets can describe the same binding layout.
impl PartialEq for Signature {
    fn eq(&self, other: &Self) -> bool {
        self.flags == other.flags
            && self.parameters == other.parameters
            && self.regions == other.regions
            && self.samplers == other.samplers
    }
}

pub(crate) fn shader(code: &[u8]) -> Result<(Cow<'_, [u8]>, Registers)> {
    Ok(dxbc::registers(code)?)
}

fn block(part: &[u8], offset: u32, size: usize) -> Result<&[u8]> {
    let start = offset as usize;
    start
        .checked_add(size)
        .filter(|_| start.is_multiple_of(4))
        .and_then(|end| part.get(start..end))
        .ok_or(Error::INVALID_ARGUMENT)
}

fn word(raw: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(raw[offset..offset + 4].try_into().unwrap())
}

impl Signature {
    fn region(
        &self,
        stage: Stage,
        file: File,
        space: u32,
        register: u32,
    ) -> Option<(usize, &Region)> {
        self.region_for(visibility(stage), file, space, register)
    }

    fn region_for(
        &self,
        scope: u32,
        file: File,
        space: u32,
        register: u32,
    ) -> Option<(usize, &Region)> {
        // Each namespace is disjoint within one visibility. A binding is
        // either all-visible or local to this stage, never both.
        let find = |scope| {
            let key = (file, space, scope, register);
            let index = self
                .regions
                .partition_point(|r| r.key() <= key)
                .checked_sub(1)?;
            let region = &self.regions[index];
            (region.file == file
                && region.space == space
                && region.visibility == scope
                && u64::from(register) < region.end())
            .then_some((index, region))
        };
        find(0).or_else(|| if scope == 0 { None } else { find(scope) })
    }

    pub(crate) fn shader<'a>(
        &self,
        link: &mut dxbc::RegisterLink,
        stage: Stage,
        code: &'a [u8],
    ) -> Result<(Cow<'a, [u8]>, Registers)> {
        Ok(link.shader(code, &|file, space, register| {
            let region = self.region(stage, file, space, register).map(|(_, r)| r);
            dxbc::BindingRange::Root {
                visibility: region.map_or(0, |r| r.visibility),
                table_end: region.and_then(|r| {
                    let parameter = self.parameters.get(r.index)?;
                    if !matches!(parameter.kind, Kind::Table(_)) {
                        return None;
                    }
                    Some(if r.count == u32::MAX {
                        u32::MAX
                    } else {
                        r.first + (r.count - 1)
                    })
                }),
            }
        })?)
    }

    pub(crate) fn parse(device: &Device, bytes: &[u8]) -> Result<Rc<Self>> {
        let part = dxbc::root_signature(bytes)?.ok_or(Error::INVALID_ARGUMENT)?;
        let mut root = Self::decode_with(device.static_samplers(), part)?;
        // Embedded signatures must not retain or return the containing shader.
        root.serialized = dxbc::root_container(part)?;
        Ok(Rc::new(root))
    }

    pub(crate) fn serialized(&self) -> &[u8] {
        &self.serialized
    }
}

fn visibility(stage: Stage) -> u32 {
    match stage {
        Stage::Compute => 0,
        Stage::Vertex => 1,
        Stage::Hull => 2,
        Stage::Domain => 3,
        Stage::Geometry => 4,
        Stage::Pixel => 5,
    }
}

#[derive(Clone, Copy)]
enum Destination {
    Shader(Stage),
    Amplification,
    Mesh,
}

impl Destination {
    fn visibility(self) -> u32 {
        match self {
            Self::Shader(stage) => visibility(stage),
            Self::Amplification => 6,
            Self::Mesh => 7,
        }
    }
    fn denied(self, flags: u32) -> bool {
        // Bit 6 enables stream output. The AS and MS deny flags are bits 8 and 9.
        let bit = match self {
            Self::Shader(stage) => visibility(stage),
            Self::Amplification => 8,
            Self::Mesh => 9,
        };
        flags & (1 << bit) != 0
    }
}
struct Input {
    stage: Destination,
    slot: u32,
    region: usize,
    offset: u32,
    size: u32,
    projection: Option<heap::Projection>,
    array: Option<dxbc::BufferArray>,
}

enum Program {
    Compute(ComputePipeline),
    Graphics(GraphicsPipeline),
}

/// Match shader reflection once at PSO creation. A root signature may contain
/// more parameters than the shader consumes.
pub(crate) struct Pipeline {
    program: Program,
    root: Rc<Signature>,
    inputs: Vec<Input>,
    next_layout: Option<Box<Pipeline>>,
}

impl Pipeline {
    pub(crate) fn root_signature(&self) -> Rc<Signature> {
        self.root.clone()
    }

    pub(crate) fn new(device: &Device, root: Rc<Signature>, code: &[u8]) -> Result<Rc<Self>> {
        Self::variants(|link| Self::compile_compute(device, root.clone(), code, link))
    }

    fn compile_compute(
        device: &Device,
        root: Rc<Signature>,
        source: &[u8],
        link: &mut dxbc::RegisterLink,
    ) -> Result<Self> {
        let (code, registers) = root.shader(link, Stage::Compute, source)?;
        let compute = device.compile_compute(&code, registers.binding_model())?;
        let shader = &compute.shader;
        let mut inputs = Vec::new();
        let link = Link {
            root: &root,
            stage: Stage::Compute,
            registers: &registers,
        };
        for c in shader.constant_buffers() {
            inputs.push(link.constant(c.slot, c.registers)?);
        }
        link.buffers(&mut inputs, shader.storage_buffers())?;
        for t in shader.storage_textures() {
            inputs.push(link.input(File::Uav, t.slot, 0)?);
        }
        for t in shader.textures() {
            if link.registers.texture_array(t.slot).is_none() {
                inputs.push(link.input(File::Srv, t.slot, 0)?);
            }
        }
        for s in shader.samplers() {
            inputs.push(link.sampler(s.slot)?);
        }
        Ok(Self {
            program: Program::Compute(compute),
            next_layout: None,
            root,
            inputs,
        })
    }

    fn graphics(
        root: Rc<Signature>,
        graphics: GraphicsPipeline,
        registers: [Registers; 5],
    ) -> Result<Self> {
        let shader = &graphics.pipeline;
        if !graphics.is_mesh() && !graphics.inputs().is_empty() && root.flags & 1 == 0
            || graphics
                .geometry
                .as_ref()
                .is_some_and(|g| g.stream_output().is_some())
                && root.flags & 0x40 == 0
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let mut inputs = Vec::new();
        let mut writes = [None; dxbc::UAV_SLOTS];
        for (index, stage) in [
            Stage::Vertex,
            Stage::Pixel,
            Stage::Geometry,
            Stage::Hull,
            Stage::Domain,
        ]
        .into_iter()
        .enumerate()
        {
            let link = Link {
                root: &root,
                stage,
                registers: &registers[index],
            };
            let (textures, samplers) = if let Some(producer) = graphics.producer(stage) {
                for c in producer.constants {
                    inputs.push(link.constant(c.slot, c.registers)?);
                }
                link.buffers(&mut inputs, producer.buffers)?;
                (producer.textures, producer.samplers)
            } else if let Some(constant) = stage.graphics() {
                for c in shader.constants.iter().filter(|c| c.stage == constant) {
                    inputs.push(link.constant(c.slot, c.registers)?);
                }
                link.buffers(&mut inputs, &shader.buffer_srvs[index])?;
                (shader.textures(), shader.samplers())
            } else {
                continue;
            };
            // Validate every declaring stage, including denied stages sharing
            // an all-visible root. Bind one descriptor per physical UAV slot.
            let mask = graphics.uav_stages.as_ref().map_or_else(
                || if stage == Stage::Pixel { u64::MAX } else { 0 },
                |stages| stages[index],
            );
            let mut add = |input: Input| -> Result<()> {
                if root.flags & (1 << visibility(stage)) != 0 {
                    return Err(Error::INVALID_ARGUMENT);
                }
                let target = (input.region, input.offset);
                match writes[input.slot as usize].replace(target) {
                    None => inputs.push(input),
                    Some(prior) if prior != target => return Err(Error::UNSUPPORTED),
                    _ => {}
                }
                Ok(())
            };
            for b in &shader.pixel_uavs {
                if mask & (1 << b.slot) != 0 {
                    add(link.buffer(b)?)?;
                }
            }
            for t in &shader.pixel_storage_textures {
                if mask & (1 << t.slot) != 0 {
                    add(link.input(File::Uav, t.slot, 0)?)?;
                }
            }
            for t in textures.iter().filter(|t| t.stage == stage) {
                if link.registers.texture_array(t.slot).is_none() {
                    inputs.push(link.input(File::Srv, t.slot, 0)?);
                }
            }
            for s in samplers.iter().filter(|s| s.stage == stage) {
                inputs.push(link.sampler(s.slot)?);
            }
        }
        let (parent, mesh) = graphics.mesh_resources();
        for (stage, resources) in [
            (Destination::Amplification, parent),
            (Destination::Mesh, mesh),
        ] {
            for r in resources {
                inputs.push(root.bind(
                    stage,
                    r.file,
                    r.slot,
                    r.size,
                    (r.register, r.space),
                    None,
                )?);
            }
        }
        if inputs.iter().any(|input| input.stage.denied(root.flags)) {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(Self {
            program: Program::Graphics(graphics),
            next_layout: None,
            root,
            inputs,
        })
    }

    pub(crate) fn mesh_stage(&self) -> bool {
        matches!(&self.program, Program::Graphics(pso) if pso.is_mesh())
    }

    pub(crate) fn graphics_stage(&self) -> bool {
        matches!(self.program, Program::Graphics(_))
    }
}

struct Link<'a> {
    root: &'a Signature,
    stage: Stage,
    registers: &'a Registers,
}

impl Signature {
    fn bind(
        &self,
        stage: Destination,
        file: File,
        slot: u32,
        size: u32,
        (register, space): (u32, u32),
        projection: Option<heap::Projection>,
    ) -> Result<Input> {
        let (region, r) = self
            .region_for(stage.visibility(), file, space, register)
            .ok_or(Error::INVALID_ARGUMENT)?;
        let offset = r
            .offset
            .checked_add(register - r.first)
            .ok_or(Error::INVALID_ARGUMENT)?;
        if let Some(parameter) = self.parameters.get(r.index) {
            match parameter.kind {
                Kind::Constants(n) if n.div_ceil(4) * 16 < size => {
                    return Err(Error::INVALID_ARGUMENT);
                }
                Kind::Table(_) => {}
                _ if size == 0 => return Err(Error::INVALID_ARGUMENT),
                _ => {}
            }
        }
        Ok(Input {
            stage,
            slot,
            region,
            offset,
            size,
            projection,
            array: None,
        })
    }
}

impl Link<'_> {
    fn input(&self, file: File, slot: u32, size: u32) -> Result<Input> {
        self.root.bind(
            Destination::Shader(self.stage),
            file,
            slot,
            size,
            self.registers.location(file, slot),
            self.registers
                .projection(file, slot)
                .map(heap::Projection::Tail)
                .or_else(|| {
                    self.registers
                        .indirect(file, slot)
                        .then_some(heap::Projection::Indirect)
                }),
        )
    }

    fn constant(&self, slot: u32, registers: u32) -> Result<Input> {
        self.input(
            File::Cbv,
            slot,
            registers.checked_mul(16).ok_or(Error::INVALID_ARGUMENT)?,
        )
    }
    fn sampler(&self, slot: u32) -> Result<Input> {
        let mut input = self.input(File::Sampler, slot, 0)?;
        if let Some((srv, count)) = self.registers.sampler_array(slot) {
            input.projection = Some(heap::Projection::Samplers { srv, count });
        }
        Ok(input)
    }

    fn buffers(&self, inputs: &mut Vec<Input>, buffers: &[dxbc::StorageUse]) -> Result<()> {
        for b in buffers {
            if b.access == StorageAccess::ReadOnly && self.registers.sampler_metadata(b.slot) {
                continue;
            }
            let array = if b.access == StorageAccess::ReadOnly {
                self.registers.buffer_array(b.slot)
            } else {
                None
            };
            // One heap walk populates both the metadata and payload slots.
            if array.is_none_or(|a| a.slot == b.slot) {
                let mut input = self.buffer(b)?;
                input.array = array;
                if b.access == StorageAccess::ReadOnly
                    && let Some((base, count, dimension)) = self.registers.texture_array(b.slot)
                {
                    debug_assert_eq!(b.slot, base);
                    input.projection = Some(heap::Projection::Layers { count, dimension });
                }
                inputs.push(input);
            }
        }
        Ok(())
    }
    fn buffer(&self, b: &dxbc::StorageUse) -> Result<Input> {
        let file = match b.access {
            StorageAccess::ReadOnly => File::Srv,
            StorageAccess::ReadWrite => File::Uav,
        };
        let size = match b.kind {
            StorageKind::Raw => 4,
            StorageKind::Feedback { .. } => 0,
            StorageKind::Structured { stride } => stride,
            StorageKind::Typed { .. } => 0,
        };
        self.input(file, b.slot, size)
    }
}

#[derive(Clone, Default)]
enum Value {
    #[default]
    Empty,
    View(Buffer, u32),
    Table(Rc<heap::Bound>),
    Constants(Vec<u8>),
    Indirect(crate::graphics::modern::BufferMemory),
}

/// Arguments are list state until a draw or dispatch. Each changed set is frozen into
/// its own table before recording a command which consumes it.
#[derive(Clone, Default)]
pub(crate) struct Arguments {
    root: Option<Rc<Signature>>,
    values: Vec<Value>,
    bound: bool,
}

impl Arguments {
    pub(crate) fn signature(&mut self, root: Option<Rc<Signature>>) {
        if let (Some(old), Some(new)) = (&self.root, &root)
            && Rc::ptr_eq(old, new)
        {
            return;
        }
        self.bound = false;
        self.values.clear();
        self.values.resize_with(
            root.as_ref().map_or(0, |r| r.parameters.len()),
            Value::default,
        );
        self.root = root;
    }

    fn kind(&self, index: u32) -> Result<Kind> {
        self.root
            .as_ref()
            .and_then(|r| r.parameters.get(index as usize))
            .map(|p| p.kind)
            .ok_or(Error::INVALID_ARGUMENT)
    }

    pub(crate) fn descriptor(
        &mut self,
        device: &Device,
        index: u32,
        kind: Kind,
        address: u64,
    ) -> Result<()> {
        if self.kind(index)? != kind
            || !address.is_multiple_of(if kind == Kind::Cbv { 256 } else { 4 })
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let (buffer, offset) = device.buffer_view_at(address, 4, kind == Kind::Uav)?;
        if buffer.heap_type() == HeapType::Readback {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.values[index as usize] = Value::View(buffer, offset);
        self.bound = false;
        Ok(())
    }

    pub(crate) fn constants(&mut self, index: u32, first: u32, words: &[u8]) -> Result<()> {
        let Kind::Constants(n) = self.kind(index)? else {
            return Err(Error::INVALID_ARGUMENT);
        };
        if first > n || words.len() > ((n - first) * 4) as usize || !words.len().is_multiple_of(4) {
            return Err(Error::INVALID_ARGUMENT);
        }
        let value = &mut self.values[index as usize];
        if matches!(value, Value::Empty) {
            *value = Value::Constants(vec![0; n.div_ceil(4) as usize * 16]);
        }
        let Value::Constants(bytes) = value else {
            return Err(Error::INVALID_ARGUMENT);
        };
        bytes[first as usize * 4..][..words.len()].copy_from_slice(words);
        self.bound = false;
        Ok(())
    }

    fn apply(&self, input: &Input, root: &Signature, table: &ShaderTable) -> Result<()> {
        let Input { slot, size, .. } = *input;
        let region = &root.regions[input.region];
        let index = region.index;
        if index >= root.parameters.len() {
            return table.write_sampler(
                slot,
                Some(root.samplers[index - root.parameters.len()].state),
            );
        }
        match (root.parameters[index].kind, &self.values[index]) {
            (Kind::Table(_), Value::Table(binding)) => {
                table.link(heap::Link {
                    table: binding.clone(),
                    file: region.file,
                    slot,
                    offset: input.offset,
                    projection: input.projection,
                    array: input.array,
                });
            }
            (kind, Value::Indirect(memory)) => table.bind_indirect(slot, kind, memory, size)?,
            (Kind::Constants(_), Value::Constants(bytes)) => {
                table.write_constants(slot, &bytes[..size as usize])?
            }
            (Kind::Cbv, Value::View(buffer, offset)) => {
                let end = offset.checked_add(size).ok_or(Error::INVALID_ARGUMENT)?;
                table.bind_constant_buffer(slot, Some((buffer, *offset..end)))?;
            }
            (kind @ (Kind::Srv | Kind::Uav), Value::View(buffer, offset)) => {
                let end = buffer.size() - (buffer.size() - *offset) % size;
                let view = Some((buffer, *offset..end));
                if kind == Kind::Srv {
                    table.write_srv(slot, view)?;
                } else {
                    table.write_uav(slot, view)?;
                }
            }
            _ => return Err(Error::INVALID_ARGUMENT),
        }
        Ok(())
    }
}

/// Compute and graphics root values persist independently across PSO changes.
#[derive(Default)]
pub(crate) struct State {
    pipeline: Option<Rc<Pipeline>>,
    heaps: [Option<Rc<Heap>>; 2],
    bundle_heaps: bool,
    pub(crate) compute: Arguments,
    pub(crate) graphics: Arguments,
    pub(crate) topology: Option<InputTopology>,
}

impl State {
    pub(crate) fn mesh_stage(&self) -> bool {
        self.pipeline.as_ref().is_some_and(|p| p.mesh_stage())
    }

    fn same_heaps(&self, heaps: &[Option<Rc<Heap>>; 2]) -> bool {
        self.heaps.iter().zip(heaps).all(|(a, b)| match (a, b) {
            (Some(a), Some(b)) => Rc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        })
    }

    pub(crate) fn set_heaps(
        &mut self,
        kind: QueueType,
        heaps: [Option<Rc<Heap>>; 2],
    ) -> Result<()> {
        let same = self.same_heaps(&heaps);
        if self.bundle_heaps && !same {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.bundle_heaps = kind == QueueType::Bundle;
        if same {
            return Ok(());
        }
        self.heaps = heaps;
        for args in [&mut self.compute, &mut self.graphics] {
            for value in &mut args.values {
                if matches!(value, Value::Table(_)) {
                    *value = Value::Empty;
                    args.bound = false;
                }
            }
        }
        Ok(())
    }

    pub(crate) fn current_uav(&self, heap: &Rc<Heap>, index: u32) -> Result<Rc<Descriptor>> {
        if !self.heaps[0]
            .as_ref()
            .is_some_and(|set| Rc::ptr_eq(set, heap))
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        heap.read(index)
    }

    pub(crate) fn table(
        &mut self,
        graphics: bool,
        index: u32,
        heap: Rc<Heap>,
        sampler: bool,
        base: u32,
    ) -> Result<()> {
        let args = if graphics {
            &mut self.graphics
        } else {
            &mut self.compute
        };
        if args.kind(index)? != Kind::Table(sampler)
            || !self.heaps[sampler as usize]
                .as_ref()
                .is_some_and(|current| Rc::ptr_eq(current, &heap))
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let root = args.root.as_ref().ok_or(Error::INVALID_ARGUMENT)?;
        let ranges = root.regions.iter().filter(|r| r.index == index as usize);
        let binding = heap::Bound::new(heap, base, ranges)?;
        args.values[index as usize] = Value::Table(binding);
        args.bound = false;
        Ok(())
    }

    pub(crate) fn inherit_bundle(&mut self, child: &State) -> Result<()> {
        if child.bundle_heaps && !self.same_heaps(&child.heaps) {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.pipeline = child.pipeline.clone();
        self.topology = child.topology;
        if child.graphics.root.is_some() {
            self.graphics = child.graphics.clone();
        } else {
            self.graphics.bound = false;
        }
        self.compute.bound = false;
        Ok(())
    }

    pub(crate) fn pipeline(&mut self, kind: QueueType, pipeline: Rc<Pipeline>) -> Result<()> {
        if !matches!(
            (kind, pipeline.graphics_stage()),
            (QueueType::Direct, _) | (QueueType::Compute, false) | (QueueType::Bundle, true)
        ) {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.pipeline = Some(pipeline);
        self.compute.bound = false;
        self.graphics.bound = false;
        Ok(())
    }

    pub(crate) fn bind(&mut self, list: &mut CommandList, graphics: bool) -> Result<()> {
        let pipeline = self.pipeline.as_ref().ok_or(Error::INVALID_ARGUMENT)?;
        if pipeline.graphics_stage() != graphics {
            return Err(Error::INVALID_ARGUMENT);
        }
        if let Program::Graphics(pso) = &pipeline.program
            && !pso.accepts_topology(self.topology)
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let args = if graphics {
            &mut self.graphics
        } else {
            &mut self.compute
        };
        if args.bound {
            return Ok(());
        }
        let root = args.root.as_ref().ok_or(Error::INVALID_ARGUMENT)?;
        if !Rc::ptr_eq(root, &pipeline.root) && root != &pipeline.root {
            return Err(Error::INVALID_ARGUMENT);
        }
        match &pipeline.program {
            Program::Compute(_) => list.set_compute_table(&pipeline.compute_table(args)?),
            Program::Graphics(pso) if pipeline.inputs.is_empty() => list.set_graphics_pipeline(pso),
            Program::Graphics(_) => list.set_graphics_table(&pipeline.graphics_table(args)?),
        }
        args.bound = true;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_bundle_heaps_are_fixed_and_must_match_the_caller() {
        let mut caller = State::default();
        let mut bundle = State::default();
        let heaps = [Some(Heap::new(false, 4, None).unwrap()), None];
        caller.set_heaps(QueueType::Direct, heaps.clone()).unwrap();
        caller.inherit_bundle(&bundle).unwrap();
        for _ in 0..2 {
            bundle.set_heaps(QueueType::Bundle, heaps.clone()).unwrap();
        }
        let other = [Some(Heap::new(false, 4, None).unwrap()), None];
        assert!(bundle.set_heaps(QueueType::Bundle, other.clone()).is_err());
        caller.inherit_bundle(&bundle).unwrap();
        caller.set_heaps(QueueType::Direct, other).unwrap();
        assert!(caller.inherit_bundle(&bundle).is_err());
        let mut empty = State::default();
        empty.set_heaps(QueueType::Bundle, [None, None]).unwrap();
        assert!(caller.inherit_bundle(&empty).is_err());
    }

    #[test]
    fn serialized_roots_bound_offsets_cost_namespaces_and_promises() {
        let mut words = [2u32, 2, 24, 0, 72, 0, 1, 0, 48, 4, 0, 60, 0, 0, 62, 0, 0, 2];
        let decode = |w: &[u32]| {
            Signature::decode(&w.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<_>>())
        };
        assert_eq!(decode(&words).unwrap().parameters.len(), 2);
        for (slot, invalid) in [
            (14, 63),
            (14, 0),
            (9, 2),
            (11, 44),
            (11, u32::MAX - 3),
            (17, 6),
        ] {
            let old = std::mem::replace(&mut words[slot], invalid);
            assert_eq!(decode(&words), Err(Error::INVALID_ARGUMENT));
            words[slot] = old;
        }
        words[7] = 8;
        assert_eq!(decode(&words), Err(Error::UNSUPPORTED));
    }
}
