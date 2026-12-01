use super::*;
use std::{borrow::Cow, cell::OnceCell};
use vertex::InputVertex;

pub struct BufferCaps;
impl BufferCaps {
    pub const DO_NOT_CLIP: u32 = 1;
    pub const SYSTEM_MEMORY: u32 = 0x800;
    pub const WRITE_ONLY: u32 = 0x1_0000;
    pub const OPTIMIZED: u32 = 0x8000_0000;
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct VertexBufferDesc {
    pub size: u32,
    pub caps: u32,
    pub fvf: u32,
    pub vertex_count: u32,
}
#[derive(Clone, Copy, PartialEq)]
pub(super) struct GeometryLayout {
    pub viewport: Viewport,
    pub target_size: [u32; 2],
    pub texcoords: [Option<u32>; 2],
    pub fog: bool,
    pub clipping: bool,
}

type ReadyVertices = Rc<[crate::graphics::DrawVertex]>;
struct Prepared {
    layout: GeometryLayout,
    // Vertices crossing the viewport need per-primitive clipping.
    vertices: Option<ReadyVertices>,
}

pub struct VertexBuffer {
    prepared: RefCell<Option<Prepared>>,
    pub(super) owner: Option<u64>,
    desc: VertexBufferDesc,
    format: VertexFormat,
    bytes: Vec<u8>,
    locked: bool,
    revision: u64,
    decoded: OnceCell<Result<Vec<InputVertex>>>,
}
impl VertexBuffer {
    pub fn new(desc: VertexBufferDesc) -> Result<Self> {
        if desc.size != 16
            || desc.caps
                & !(BufferCaps::DO_NOT_CLIP | BufferCaps::SYSTEM_MEMORY | BufferCaps::WRITE_ONLY)
                != 0
            || desc.vertex_count == 0
            || desc.vertex_count > u16::MAX.into()
        {
            return Err(Direct3dError::INVALID_PARAMETERS);
        }
        let format = VertexFormat::new(desc.fvf)?;
        let len = (desc.vertex_count as usize)
            .checked_mul(format.size())
            .ok_or(Direct3dError::OUT_OF_MEMORY)?;
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(len)
            .map_err(|_| Direct3dError::OUT_OF_MEMORY)?;
        bytes.resize(len, 0);
        Ok(Self {
            prepared: RefCell::default(),
            owner: None,
            desc,
            format,
            bytes,
            locked: false,
            revision: 0,
            decoded: OnceCell::new(),
        })
    }
    pub(super) fn prepared_vertices(
        &self,
        layout: GeometryLayout,
        build: impl FnOnce() -> Option<ReadyVertices>,
    ) -> Option<ReadyVertices> {
        if let Some(entry) = self
            .prepared
            .borrow()
            .as_ref()
            .filter(|p| p.layout == layout)
        {
            return entry.vertices.clone();
        }
        let vertices = build();
        self.prepared.replace(Some(Prepared {
            layout,
            vertices: vertices.clone(),
        }));
        vertices
    }
    pub fn descriptor(&self) -> VertexBufferDesc {
        self.desc
    }
    pub fn revision(&self) -> u64 {
        self.revision
    }
    pub fn lock(&mut self) -> Result<&mut [u8]> {
        if self.locked {
            return Err(Direct3dError::BUFFER_LOCKED);
        }
        self.locked = true;
        self.decoded.take();
        self.prepared.get_mut().take();
        Ok(&mut self.bytes)
    }
    pub fn unlock(&mut self) -> Result<()> {
        if !self.locked {
            return Err(Direct3dError::INVALID_PARAMETERS);
        }
        self.locked = false;
        self.revision += 1;
        Ok(())
    }
    pub fn optimize(&mut self) -> Result<()> {
        if self.locked {
            return Err(Direct3dError::BUFFER_LOCKED);
        }
        // Unused capacity may contain invalid vertices. Whole-buffer decoding
        // is optional preparation, never validation of a later draw range.
        self.cache_vertices();
        self.desc.caps |= BufferCaps::OPTIMIZED;
        Ok(())
    }
    fn cache_vertices(&self) {
        self.decoded.get_or_init(|| {
            self.format.decode(
                &self.bytes,
                self.desc.vertex_count as usize,
                self.format.size(),
            )
        });
    }
    pub(super) fn cached_vertices(&self) -> Option<&[InputVertex]> {
        self.decoded.get()?.as_deref().ok()
    }
    pub(super) fn vertices(&self, first: usize, count: usize) -> Result<Cow<'_, [InputVertex]>> {
        if self.locked {
            return Err(Direct3dError::BUFFER_LOCKED);
        }
        let capacity = self.desc.vertex_count as usize;
        let end = first
            .checked_add(count)
            .filter(|&end| end <= capacity)
            .ok_or(Direct3dError::INVALID_VERTEX)?;
        if count == capacity || self.desc.caps & BufferCaps::OPTIMIZED != 0 {
            self.cache_vertices();
        }
        match self.decoded.get() {
            Some(Ok(all)) => Ok(Cow::Borrowed(&all[first..end])),
            Some(Err(e)) if count == capacity => Err(*e),
            _ => {
                let stride = self.format.size();
                self.format
                    .decode(&self.bytes[first * stride..end * stride], count, stride)
                    .map(Cow::Owned)
            }
        }
    }
    pub(super) fn check_device(&self, device: &Device) -> Result<()> {
        device.at_least(Version::V3)?;
        if self
            .owner
            .is_some_and(|id| id != device.target.creator().id())
        {
            return Err(Direct3dError::INVALID_PARAMETERS);
        }
        VertexFormat::for_version(self.desc.fvf, device.version)?;
        Ok(())
    }
    pub fn process_vertices(
        &mut self,
        device: &Device,
        destination: usize,
        source: &VertexBuffer,
        first: usize,
        count: usize,
        lighting: bool,
    ) -> Result<()> {
        source.check_device(device)?;
        let vertices = source.vertices(first, count)?;
        self.process(device, destination, &vertices, lighting)
    }
    pub fn process_strided(
        &mut self,
        device: &Device,
        destination: usize,
        fvf: u32,
        streams: &StridedVertices,
        count: usize,
        lighting: bool,
    ) -> Result<()> {
        device.at_least(Version::V7)?;
        let input = VertexFormat::new(fvf)?.decode_strided(streams, count)?;
        self.process(device, destination, &input, lighting)
    }
    fn process(
        &mut self,
        device: &Device,
        start: usize,
        input: &[InputVertex],
        lighting: bool,
    ) -> Result<()> {
        self.check_device(device)?;
        if self.locked {
            return Err(Direct3dError::BUFFER_LOCKED);
        }
        if self.desc.fvf & 0x0e != 4
            || start
                .checked_add(input.len())
                .is_none_or(|n| n > self.desc.vertex_count as usize)
        {
            return Err(Direct3dError::INVALID_VERTEX);
        }
        let image = device.target.render_image()?;
        let lights = device.lights_for(&device.state, device.current.as_ref());
        let mut t = draw::transform_for(&device.state, device.viewport(), &lights, &image);
        t.lighting = lighting;
        let stride = self.format.size();
        let mut output = Vec::with_capacity(input.len() * stride);
        for &v in input {
            self.format
                .encode(&t.process(v)?.transformed()?, &mut output);
        }
        let at = start * stride;
        self.bytes[at..at + output.len()].copy_from_slice(&output);
        self.revision += 1;
        self.decoded.take();
        self.prepared.get_mut().take();
        Ok(())
    }
}
