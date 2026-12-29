use super::{Device, Error, FeatureLevel, ImmediateContext, Result};
use crate::graphics::{
    Renderer,
    modern::{BufferData, BufferMemory},
    tiled::{TileLayout, TileMemory, TilePool},
};
use std::{
    cell::Cell,
    ops::{BitOr, Range},
    rc::Rc,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BufferBind(pub u32);

impl BufferBind {
    pub const VERTEX: Self = Self(1);
    pub const INDEX: Self = Self(2);
    pub const CONSTANT: Self = Self(4);
    pub const SHADER_RESOURCE: Self = Self(8);
    pub const STREAM_OUTPUT: Self = Self(0x10);
    pub const RENDER_TARGET: Self = Self(0x20);
    pub const UNORDERED_ACCESS: Self = Self(0x80);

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
    Dynamic,
    Staging(CpuAccess),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CpuAccess {
    Read,
    Write,
    ReadWrite,
}

impl CpuAccess {
    pub(super) fn permits(self, mode: MapMode) -> bool {
        matches!(
            (self, mode),
            (Self::Read | Self::ReadWrite, MapMode::Read)
                | (Self::Write | Self::ReadWrite, MapMode::Write)
                | (Self::ReadWrite, MapMode::ReadWrite)
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MapMode {
    Read,
    Write,
    ReadWrite,
    WriteDiscard,
    WriteNoOverwrite,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BufferDesc {
    pub byte_width: u32,
    pub bind: BufferBind,
    pub usage: BufferUsage,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BufferLayout {
    Raw,
    Structured { stride: u32 },
}

impl BufferLayout {
    pub(super) fn stride(self) -> u32 {
        match self {
            Self::Raw => 4,
            Self::Structured { stride } => stride,
        }
    }
}

pub(super) struct BufferStorage {
    pub(super) on12: Option<Rc<super::on12::Wrapped>>,
    pub(super) desc: BufferDesc,
    pub(super) default_cpu_access: Option<CpuAccess>,
    pub(super) layout: Option<BufferLayout>,
    pub(super) indirect: bool,
    pub(super) memory: BufferMemory,
    // Placed D3D12 buffers use a bounded projection for whole-buffer reads.
    read_view: Option<BufferMemory>,
    pub(super) stream_cursor: Option<BufferMemory>,
    mapped: Cell<bool>,
}

impl BufferStorage {
    // Alias wrappers share a single lease on their backing. A
    // placed heap can hold several disjoint resources with separate leases.
    pub(super) fn same_backing(&self, other: &Self) -> bool {
        std::ptr::eq(self, other)
            || matches!((&self.on12, &other.on12), (Some(a), Some(b)) if Rc::ptr_eq(a, b))
    }

    pub(super) fn binding(&self) -> &BufferMemory {
        self.read_view.as_ref().unwrap_or(&self.memory)
    }

    pub(super) fn base(&self) -> u32 {
        self.read_view
            .as_ref()
            .and_then(BufferMemory::view_source)
            .map_or(0, |(_, base)| base)
    }

    pub(super) fn is_mapped(&self) -> bool {
        self.mapped.get() || self.is_offered()
    }

    pub(super) fn is_offered(&self) -> bool {
        self.memory.is_offered() || self.on12.as_ref().is_some_and(|lease| !lease.accessible())
    }

    pub(super) fn snapshot(&self) -> Result<Rc<[u8]>> {
        if self.is_mapped() {
            return Err(Error::INVALID_CALL);
        }
        if let Some(contents) = self.binding().cpu_contents() {
            Ok(contents)
        } else if self.memory.is_initial_zero() {
            copy_contents(self.desc.byte_width, None)
        } else {
            Err(Error::WAS_STILL_DRAWING)
        }
    }

    pub(super) fn draw_data(&self) -> Result<BufferData> {
        if self.is_mapped() {
            return Err(Error::INVALID_CALL);
        }
        if self.on12.is_some() {
            return Ok(BufferData::Device(self.binding().clone()));
        }
        Ok(match self.memory.cpu_contents() {
            Some(bytes) => BufferData::Host(bytes),
            None => BufferData::Device(self.memory.clone()),
        })
    }
}

#[derive(Clone)]
pub struct Buffer(pub(super) Device, pub(super) Rc<BufferStorage>);

impl Buffer {
    pub fn desc(&self) -> BufferDesc {
        self.1.desc
    }

    pub fn layout(&self) -> Option<BufferLayout> {
        self.1.layout
    }

    pub fn device(&self) -> Device {
        self.0.clone()
    }

    pub fn same_object(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.1, &other.1)
    }
    pub(super) fn check_indirect(&self, device: &Device, offset: u32, size: u32) -> Result<()> {
        if !device.same_object(&self.0)
            || !self.1.indirect
            || !offset.is_multiple_of(4)
            || offset
                .checked_add(size)
                .is_none_or(|end| end > self.desc().byte_width)
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        if self.1.is_mapped() {
            return Err(Error::INVALID_CALL);
        }
        Ok(())
    }
    pub(super) fn capture_update_region(
        &self,
        device: &Device,
        offset: u32,
        bytes: &[u8],
        revision1: bool,
    ) -> Result<Rc<[u8]>> {
        device.dxgi_device().check_live()?;
        let size = u32::try_from(bytes.len()).map_err(|_| Error::INVALID_ARGUMENT)?;
        if !device.same_object(&self.0)
            || self.desc().usage != BufferUsage::Default
            || offset
                .checked_add(size)
                .is_none_or(|end| end > self.desc().byte_width)
            || self.desc().bind.contains(BufferBind::CONSTANT)
                && (!revision1 || !(offset | size).is_multiple_of(16))
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        if self.1.is_mapped() {
            return Err(Error::INVALID_CALL);
        }
        copy_contents(size, Some(bytes))
    }

    pub(super) fn capture_update(&self, device: &Device, bytes: &[u8]) -> Result<Rc<[u8]>> {
        device.dxgi_device().check_live()?;
        if !device.same_object(&self.0) || self.desc().usage != BufferUsage::Default {
            return Err(Error::INVALID_ARGUMENT);
        }
        if self.1.is_mapped() {
            return Err(Error::INVALID_CALL);
        }
        copy_contents(self.desc().byte_width, Some(bytes))
    }
}

impl Device {
    pub fn create_tile_pool(&self, desc: BufferDesc) -> Result<Buffer> {
        self.dxgi_device().check_live()?;
        if desc.usage != BufferUsage::Default || desc.bind.0 != 0 || desc.byte_width == 0 {
            return Err(Error::INVALID_ARGUMENT);
        }
        let pool = TilePool::new(u64::from(desc.byte_width)).ok_or(Error::INVALID_ARGUMENT)?;
        self.require_tiled_resources(1)?;
        Ok(Buffer(
            self.clone(),
            Rc::new(BufferStorage {
                on12: None,
                read_view: None,
                desc,
                default_cpu_access: None,
                layout: None,
                indirect: false,
                memory: BufferMemory::with_tile_pool(pool),
                stream_cursor: None,
                mapped: Cell::new(false),
            }),
        ))
    }

    fn validate_tiled_buffer(&self, desc: BufferDesc, indirect: bool) -> Result<()> {
        let supported =
            BufferBind::SHADER_RESOURCE | BufferBind::RENDER_TARGET | BufferBind::UNORDERED_ACCESS;
        if desc.usage != BufferUsage::Default
            || !supported.contains(desc.bind)
            || indirect && !desc.byte_width.is_multiple_of(4)
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.require_tiled_resources(1)
    }

    pub fn create_tiled_buffer(
        &self,
        desc: BufferDesc,
        layout: Option<BufferLayout>,
        indirect: bool,
    ) -> Result<Buffer> {
        self.dxgi_device().check_live()?;
        self.validate_tiled_buffer(desc, indirect)?;
        let tiles = TileLayout::buffer(desc.byte_width).ok_or(Error::INVALID_ARGUMENT)?;
        self.create_buffer_allocation(
            desc,
            layout,
            indirect,
            None,
            None,
            Some(TileMemory::new(tiles)),
        )
    }

    pub fn create_buffer(&self, desc: BufferDesc, initial: Option<&[u8]>) -> Result<Buffer> {
        self.create_buffer_allocation(desc, None, false, None, initial, None)
    }

    pub(super) fn create_mappable_default_buffer(
        &self,
        desc: BufferDesc,
        access: CpuAccess,
        initial: Option<&[u8]>,
    ) -> Result<Buffer> {
        if desc.usage != BufferUsage::Default
            || !(BufferBind::SHADER_RESOURCE | BufferBind::UNORDERED_ACCESS).contains(desc.bind)
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        if !self.supports_default_resource_mapping() {
            return Err(Error::UNSUPPORTED);
        }
        self.create_buffer_allocation(desc, None, false, Some(access), initial, None)
    }

    pub fn create_storage_buffer(
        &self,
        desc: BufferDesc,
        layout: BufferLayout,
        initial: Option<&[u8]>,
    ) -> Result<Buffer> {
        self.create_buffer_allocation(desc, Some(layout), false, None, initial, None)
    }

    pub fn create_indirect_buffer(
        &self,
        desc: BufferDesc,
        layout: Option<BufferLayout>,
        initial: Option<&[u8]>,
    ) -> Result<Buffer> {
        self.dxgi_device().check_live()?;
        if self
            .feature_level()
            .is_some_and(|level| level < FeatureLevel::Level10_0)
        {
            return Err(Error::UNSUPPORTED);
        }
        if !matches!(desc.usage, BufferUsage::Default | BufferUsage::Immutable)
            || desc.bind.contains(BufferBind::CONSTANT)
            || !desc.byte_width.is_multiple_of(4)
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.create_buffer_allocation(desc, layout, true, None, initial, None)
    }

    fn validate_buffer(
        &self,
        desc: BufferDesc,
        layout: Option<BufferLayout>,
        indirect: bool,
        default_access: Option<CpuAccess>,
        initial: Option<&[u8]>,
        tiled: bool,
    ) -> Result<()> {
        self.dxgi_device().check_live()?;
        let staging = matches!(desc.usage, BufferUsage::Staging(_));
        if desc.byte_width == 0
            || (staging && desc.bind.0 != 0)
            || (!staging && !indirect && desc.bind.0 == 0 && default_access.is_none() && !tiled)
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let stream_output = desc.bind.contains(BufferBind::STREAM_OUTPUT);
        if stream_output
            && (desc.usage != BufferUsage::Default
                || self
                    .feature_level()
                    .is_some_and(|level| level < FeatureLevel::Level10_0))
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let render_target = desc.bind.contains(BufferBind::RENDER_TARGET);
        if render_target
            && (desc.usage != BufferUsage::Default
                || matches!(layout, Some(BufferLayout::Structured { .. }))
                || self
                    .feature_level()
                    .is_some_and(|level| level < FeatureLevel::Level10_0))
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let shader = BufferBind::SHADER_RESOURCE | BufferBind::UNORDERED_ACCESS;
        if let Some(layout) = layout {
            let stride = layout.stride();
            if !stride.is_multiple_of(4)
                || !(4..=2048).contains(&stride)
                || !desc.byte_width.is_multiple_of(stride)
                || desc.bind.0 & shader.0 == 0
                || matches!(layout, BufferLayout::Structured { .. })
                    && desc.bind.0 & (BufferBind::VERTEX | BufferBind::INDEX).0 != 0
            {
                return Err(Error::INVALID_ARGUMENT);
            }
        }
        if desc.bind.contains(BufferBind::UNORDERED_ACCESS) {
            if desc.usage != BufferUsage::Default {
                return Err(Error::INVALID_ARGUMENT);
            }
            self.check_compute()?;
        }
        if !staging
            && self
                .feature_level()
                .is_some_and(|level| level <= FeatureLevel::Level9_3)
            && desc.bind.0.count_ones() != 1
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        if desc.bind.contains(BufferBind::CONSTANT) {
            if desc.bind != BufferBind::CONSTANT || !desc.byte_width.is_multiple_of(16) {
                return Err(Error::INVALID_ARGUMENT);
            }
        } else if !(BufferBind::VERTEX
            | BufferBind::INDEX
            | BufferBind::STREAM_OUTPUT
            | BufferBind::RENDER_TARGET
            | shader)
            .contains(desc.bind)
        {
            return Err(Error::UNSUPPORTED);
        }
        if !tiled && u64::from(desc.byte_width) > self.context_state().limits.buffer_bytes {
            return Err(Error::UNSUPPORTED);
        }
        if desc.usage == BufferUsage::Immutable && initial.is_none() {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(())
    }

    pub(super) fn wrap_buffer(
        &self,
        desc: BufferDesc,
        layout: Option<BufferLayout>,
        indirect: bool,
        (memory, offset): (&BufferMemory, u32),
        lease: Rc<super::on12::Wrapped>,
    ) -> Result<Buffer> {
        let tiled = memory.tiled_resource().is_some();
        if tiled {
            self.validate_tiled_buffer(desc, indirect)?;
        }
        self.validate_buffer(desc, layout, indirect, None, None, tiled)?;
        let stream_cursor = desc
            .bind
            .contains(BufferBind::STREAM_OUTPUT)
            .then(|| lease.stream_cursor());
        Ok(Buffer(
            self.clone(),
            Rc::new(BufferStorage {
                on12: Some(lease),
                desc,
                layout,
                indirect,
                read_view: (desc.byte_width != memory.size())
                    .then(|| memory.range_view(offset, desc.byte_width)),
                memory: memory.clone(),
                default_cpu_access: None,
                stream_cursor,
                mapped: Cell::new(false),
            }),
        ))
    }

    fn create_buffer_allocation(
        &self,
        desc: BufferDesc,
        layout: Option<BufferLayout>,
        indirect: bool,
        default_access: Option<CpuAccess>,
        initial: Option<&[u8]>,
        tiled: Option<TileMemory>,
    ) -> Result<Buffer> {
        self.validate_buffer(
            desc,
            layout,
            indirect,
            default_access,
            initial,
            tiled.is_some(),
        )?;
        let stream_output = desc.bind.contains(BufferBind::STREAM_OUTPUT);
        let memory = if let Some(tiled) = tiled {
            BufferMemory::with_tiled_resource(desc.byte_width, tiled, indirect)
        } else if initial.is_none()
            && desc.usage == BufferUsage::Default
            && desc.bind == BufferBind::UNORDERED_ACCESS
            && !indirect
        {
            BufferMemory::zeroed(desc.byte_width)
        } else {
            let bytes = copy_contents(desc.byte_width, initial)?;
            if indirect {
                BufferMemory::new_indirect(bytes)
            } else {
                BufferMemory::new(bytes)
            }
        };
        if memory.tiled_resource().is_none() {
            memory.set_charge(Some(
                self.0
                    .adapter()
                    .charge(self.0.process(), u64::from(desc.byte_width))?,
            ));
        }
        Ok(Buffer(
            self.clone(),
            Rc::new(BufferStorage {
                on12: None,
                read_view: None,
                desc,
                default_cpu_access: default_access,
                layout,
                indirect,
                memory,
                stream_cursor: stream_output
                    .then(|| BufferMemory::new(super::stream_output::cursor_contents(0))),
                mapped: Cell::new(false),
            }),
        ))
    }
}

impl ImmediateContext {
    pub fn update_buffer(&self, buffer: &Buffer, bytes: &[u8]) -> Result<()> {
        self.1.queue.ready()?;
        let replacement = buffer.capture_update(&self.0, bytes)?;
        if self.host_predication_passes()? {
            self.apply_update(buffer, replacement)?;
        }
        Ok(())
    }

    pub fn update_buffer_with_renderer(
        &self,
        renderer: &mut impl Renderer,
        buffer: &Buffer,
        bytes: &[u8],
    ) -> Result<()> {
        let replacement = buffer.capture_update(&self.0, bytes)?;
        self.apply_update_with_renderer(renderer, buffer, replacement)
    }

    pub fn update_buffer_region(
        &self,
        renderer: &mut impl Renderer,
        buffer: &Buffer,
        offset: u32,
        bytes: &[u8],
    ) -> Result<()> {
        self.update_buffer_region_impl(renderer, buffer, offset, bytes, false)
    }

    pub(super) fn update_buffer_region_impl(
        &self,
        renderer: &mut impl Renderer,
        buffer: &Buffer,
        offset: u32,
        bytes: &[u8],
        revision1: bool,
    ) -> Result<()> {
        let snapshot = buffer.capture_update_region(&self.0, offset, bytes, revision1)?;
        self.apply_update_region(renderer, buffer, offset, snapshot)
    }

    pub(super) fn apply_update_region(
        &self,
        renderer: &mut impl Renderer,
        buffer: &Buffer,
        offset: u32,
        snapshot: Rc<[u8]>,
    ) -> Result<()> {
        self.check_submission(renderer)?;
        if buffer.1.is_mapped() {
            return Err(Error::INVALID_CALL);
        }
        if snapshot.is_empty() {
            return Ok(());
        }
        let offset = buffer.1.base() + offset;
        let source = BufferMemory::new(snapshot);
        let result = if let Some(predicate) = self.active_predication()? {
            renderer.copy_modern_buffer_predicated(
                &source,
                0,
                &buffer.1.memory,
                offset,
                source.size(),
                &predicate,
            )
        } else {
            renderer.copy_modern_buffer(&source, 0, &buffer.1.memory, offset, source.size())
        };
        result.map_err(|error| self.0.render_error(error))?;
        self.context_state().buffer_updated(&buffer.1);
        Ok(())
    }

    pub(super) fn apply_update_with_renderer(
        &self,
        renderer: &mut impl Renderer,
        buffer: &Buffer,
        replacement: Rc<[u8]>,
    ) -> Result<()> {
        self.check_submission(renderer)?;
        if buffer.1.is_mapped() {
            return Err(Error::INVALID_CALL);
        }
        if buffer.1.read_view.is_some() || buffer.1.memory.tiled_resource().is_some() {
            return self.apply_update_region(renderer, buffer, 0, replacement);
        }
        let Some(predicate) = self.active_predication()? else {
            return self.apply_update(buffer, replacement);
        };
        let source = BufferMemory::new(replacement);
        renderer
            .copy_modern_buffer_predicated(
                &source,
                0,
                &buffer.1.memory,
                0,
                source.size(),
                &predicate,
            )
            .map_err(|error| self.0.render_error(error))?;
        self.context_state().buffer_updated(&buffer.1);
        Ok(())
    }

    pub(super) fn apply_update(&self, buffer: &Buffer, replacement: Rc<[u8]>) -> Result<()> {
        if buffer.1.is_mapped() {
            return Err(Error::INVALID_CALL);
        }
        if buffer.1.memory.tiled_resource().is_some() || buffer.1.memory.tile_pool().is_some() {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.replace_buffer_bytes(buffer, replacement)
    }

    pub fn map_buffer(&self, buffer: &Buffer, mode: MapMode) -> Result<BufferMapping> {
        self.1.queue.ready()?;
        let desc = self.check_buffer_map(buffer, mode)?;
        if buffer.1.is_mapped() {
            return Err(Error::INVALID_CALL);
        }
        let bytes = match mode {
            MapMode::WriteDiscard => MappingBytes::Write(copy_bytes(desc.byte_width, None)?),
            MapMode::Read => MappingBytes::Read(buffer.1.snapshot()?),
            _ => MappingBytes::Write(copy_bytes(desc.byte_width, Some(&buffer.1.snapshot()?))?),
        };
        buffer.1.mapped.set(true);
        self.context_state().buffer_updated(&buffer.1);
        Ok(BufferMapping {
            buffer: buffer.clone(),
            mode,
            bytes,
        })
    }

    pub(super) fn try_map_buffer_with_renderer(
        &self,
        renderer: &mut impl Renderer,
        buffer: &Buffer,
        mode: MapMode,
    ) -> Result<BufferMapping> {
        self.check_submission(renderer)?;
        match self.map_buffer(buffer, mode) {
            Err(Error::WAS_STILL_DRAWING) => {
                renderer
                    .try_synchronize_modern_buffer(&buffer.1.memory)
                    .map_err(|error| self.0.render_error(error))?;
                self.map_buffer(buffer, mode)
            }
            result => result,
        }
    }

    pub async fn map_buffer_with_renderer(
        &self,
        renderer: &mut impl Renderer,
        buffer: &Buffer,
        mode: MapMode,
    ) -> Result<BufferMapping> {
        self.check_submission(renderer)?;
        self.check_buffer_map(buffer, mode)?;
        if buffer.1.is_mapped() {
            return Err(Error::INVALID_CALL);
        }
        if mode != MapMode::WriteDiscard
            && buffer.1.memory.cpu_contents().is_none()
            && !buffer.1.memory.is_initial_zero()
        {
            renderer
                .synchronize_modern_buffer(&buffer.1.memory)
                .await
                .map_err(|error| self.0.render_error(error))?;
        }
        self.map_buffer(buffer, mode)
    }

    fn check_buffer_map(&self, buffer: &Buffer, mode: MapMode) -> Result<BufferDesc> {
        self.0.dxgi_device().check_live()?;
        if !self.0.same_object(&buffer.0) {
            return Err(Error::INVALID_ARGUMENT);
        }
        let desc = buffer.desc();
        let allowed = match desc.usage {
            BufferUsage::Dynamic => match mode {
                MapMode::WriteDiscard => true,
                MapMode::WriteNoOverwrite => {
                    self.0.feature_level().is_none()
                        || ((!desc.bind.contains(BufferBind::CONSTANT)
                            || self.0.2.versioned_transfers)
                            && (!desc.bind.contains(BufferBind::SHADER_RESOURCE)
                                || self
                                    .0
                                    .supports_multisample_forced_one_and_no_overwrite_srv()))
                }
                _ => false,
            },
            BufferUsage::Staging(access) => access.permits(mode),
            BufferUsage::Default => buffer
                .1
                .default_cpu_access
                .is_some_and(|access| access.permits(mode)),
            _ => false,
        };
        if !allowed {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(desc)
    }

    pub fn copy_buffer(&self, dst: &Buffer, src: &Buffer) -> Result<()> {
        self.1.queue.ready()?;
        self.check_buffer_copy(dst, src)?;
        if dst.desc().byte_width != src.desc().byte_width {
            return Err(Error::INVALID_ARGUMENT);
        }
        if self.host_predication_passes()? {
            self.replace_buffer_bytes(dst, src.1.snapshot()?)?;
        }
        Ok(())
    }

    pub fn copy_buffer_with_renderer(
        &self,
        renderer: &mut impl Renderer,
        dst: &Buffer,
        src: &Buffer,
    ) -> Result<()> {
        let size = src.desc().byte_width;
        if dst.desc().byte_width != size {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.copy_buffer_region_with_renderer(renderer, dst, 0, src, 0..size)
    }

    pub fn copy_buffer_region_with_renderer(
        &self,
        renderer: &mut impl Renderer,
        dst: &Buffer,
        dst_offset: u32,
        src: &Buffer,
        region: Range<u32>,
    ) -> Result<()> {
        self.copy_buffer_region_impl(renderer, dst, dst_offset, src, region, false)
    }

    pub(super) fn copy_buffer_region_impl(
        &self,
        renderer: &mut impl Renderer,
        dst: &Buffer,
        dst_offset: u32,
        src: &Buffer,
        region: Range<u32>,
        allow_overlap: bool,
    ) -> Result<()> {
        self.check_submission(renderer)?;
        self.check_buffer_copy_impl(dst, src, allow_overlap)?;
        let size = region
            .end
            .checked_sub(region.start)
            .ok_or(Error::INVALID_ARGUMENT)?;
        if region.end > src.desc().byte_width
            || dst_offset
                .checked_add(size)
                .is_none_or(|end| end > dst.desc().byte_width)
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        if size == 0 {
            return Ok(());
        }
        let predicate = self.active_predication()?;
        if src.same_object(dst) {
            if region.start == dst_offset {
                return Ok(());
            }
            if predicate.is_none()
                && let Some(previous) = src.1.binding().cpu_contents()
            {
                let mut replacement = copy_bytes(dst.desc().byte_width, Some(&previous))?;
                replacement.copy_within(
                    region.start as usize..region.end as usize,
                    dst_offset as usize,
                );
                return self.replace_buffer_bytes(dst, replacement.into());
            }
        }
        if predicate.is_none()
            && dst.1.read_view.is_none()
            && dst.1.memory.tiled_resource().is_none()
            && let Some(source) = src.1.binding().cpu_contents()
        {
            if dst_offset == 0 && size == dst.desc().byte_width && size == src.desc().byte_width {
                return self.replace_buffer_bytes(dst, source);
            }
            if dst.1.memory.cpu_contents().is_some() {
                return self.copy_buffer_region(dst, dst_offset, src, region);
            }
        }
        let source_offset = src.1.base() + region.start;
        let dst_offset = dst.1.base() + dst_offset;
        let scratch = if src.1.memory.id() == dst.1.memory.id() {
            let scratch = BufferMemory::zeroed(size);
            renderer
                .copy_modern_buffer(&src.1.memory, source_offset, &scratch, 0, size)
                .map_err(|error| self.0.render_error(error))?;
            Some(scratch)
        } else {
            None
        };
        let (source, offset) = scratch
            .as_ref()
            .map_or((&src.1.memory, source_offset), |memory| (memory, 0));
        let result = match predicate {
            Some(predicate) => renderer.copy_modern_buffer_predicated(
                source,
                offset,
                &dst.1.memory,
                dst_offset,
                size,
                &predicate,
            ),
            None => renderer.copy_modern_buffer(source, offset, &dst.1.memory, dst_offset, size),
        };
        result.map_err(|error| self.0.render_error(error))?;
        self.context_state().buffer_updated(&dst.1);
        Ok(())
    }

    pub fn copy_buffer_region(
        &self,
        dst: &Buffer,
        dst_offset: u32,
        src: &Buffer,
        region: Range<u32>,
    ) -> Result<()> {
        self.1.queue.ready()?;
        self.check_buffer_copy(dst, src)?;
        if !self.host_predication_passes()? {
            return Ok(());
        }
        let src_bytes = src.1.snapshot()?;
        let source = src_bytes
            .get(region.start as usize..region.end as usize)
            .ok_or(Error::INVALID_ARGUMENT)?;
        let start = dst_offset as usize;
        let end = start
            .checked_add(source.len())
            .ok_or(Error::INVALID_ARGUMENT)?;
        let previous = dst.1.snapshot()?;
        if end > previous.len() {
            return Err(Error::INVALID_ARGUMENT);
        }
        if !source.is_empty() {
            let mut replacement = copy_bytes(dst.desc().byte_width, Some(&previous))?;
            replacement[start..end].copy_from_slice(source);
            self.replace_buffer_bytes(dst, replacement.into())?;
        }
        Ok(())
    }

    pub(super) fn check_buffer_copy(&self, dst: &Buffer, src: &Buffer) -> Result<()> {
        self.check_buffer_copy_impl(dst, src, false)
    }

    pub(super) fn check_buffer_copy_impl(
        &self,
        dst: &Buffer,
        src: &Buffer,
        allow_overlap: bool,
    ) -> Result<()> {
        self.0.dxgi_device().check_live()?;
        if !self.0.same_object(&src.0)
            || !self.0.same_object(&dst.0)
            || !allow_overlap && src.same_object(dst)
            || dst.desc().usage == BufferUsage::Immutable
            || src.1.memory.tile_pool().is_some()
            || dst.1.memory.tile_pool().is_some()
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        if src.1.is_mapped() || dst.1.is_mapped() {
            return Err(Error::INVALID_CALL);
        }
        Ok(())
    }

    fn replace_buffer_bytes(&self, buffer: &Buffer, replacement: Rc<[u8]>) -> Result<()> {
        if buffer.1.read_view.is_some() {
            buffer
                .1
                .memory
                .write_upload(buffer.1.base() as usize, &replacement)
                .map_err(|e| self.0.render_error(e))?;
        } else {
            buffer.1.memory.replace_cpu_contents(replacement);
        }
        self.context_state().buffer_updated(&buffer.1);
        Ok(())
    }
}

enum MappingBytes {
    Read(Rc<[u8]>),
    Write(Vec<u8>),
}

pub struct BufferMapping {
    buffer: Buffer,
    mode: MapMode,
    bytes: MappingBytes,
}

impl BufferMapping {
    pub fn bytes(&self) -> Option<&[u8]> {
        match &self.bytes {
            MappingBytes::Read(data) => Some(data),
            MappingBytes::Write(data) if self.mode == MapMode::ReadWrite => Some(data),
            _ => None,
        }
    }

    pub fn bytes_mut(&mut self) -> Option<&mut [u8]> {
        match &mut self.bytes {
            MappingBytes::Write(data) => Some(data),
            MappingBytes::Read(_) => None,
        }
    }

    pub fn unmap(mut self) -> Result<()> {
        let device = &self.buffer.0;
        device.dxgi_device().check_live()?;
        if let MappingBytes::Write(data) = &mut self.bytes {
            self.buffer
                .1
                .memory
                .replace_cpu_contents(std::mem::take(data).into());
        }
        Ok(())
    }
}

impl Drop for BufferMapping {
    fn drop(&mut self) {
        self.buffer.1.mapped.set(false);
        self.buffer.0.context_state().buffer_updated(&self.buffer.1);
    }
}

fn copy_contents(count: u32, initial: Option<&[u8]>) -> Result<Rc<[u8]>> {
    Ok(copy_bytes(count, initial)?.into())
}

fn copy_bytes(count: u32, initial: Option<&[u8]>) -> Result<Vec<u8>> {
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
    Ok(bytes)
}

#[cfg(test)]
mod tests;
