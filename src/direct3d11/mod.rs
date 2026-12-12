use crate::{
    direct3d::programmed::{self as legacy, interop::SharedTextureLease},
    dxgi,
    graphics::{
        Clear, Image, PixelFormat, Rect, RenderError, Renderer,
        modern::{DepthReadOnly, SamplePattern, TextureDimension},
    },
};
use std::{ops::Range, rc::Rc};

#[cfg(test)]
pub(crate) use crate::test_dxbc;

type WeakNative = std::rc::Weak<dyn std::any::Any>;

fn weak_native<T: 'static>(owner: &Rc<T>) -> WeakNative {
    Rc::<T>::downgrade(owner)
}

pub mod abi;
mod annotations;
mod buffer_target;
mod class_linkage;
mod command_list;
mod compute;
mod context;
pub mod creation;
mod features;
mod fence;
pub use fence::Fence;
mod geometry;
mod offering;
pub mod on12;
pub use offering::{OfferPriority, OfferResource, ReclaimResult};
pub mod queries;
mod removal;
mod resources;
mod revision1;
pub use revision1::{ContextInterface, DeviceContextState};
mod sampler;
mod shader;
mod sharing;
mod state_cache;
mod stream_output;
mod tessellation;
mod texture;
mod threading;
mod tiled;
mod uav_slots;
pub use crate::{
    graphics::{PipelineStatistics, StreamOutputStatistics, modern::Adjacency},
    shaders::dxbc::CounterMode as UavCounter,
};
pub use class_linkage::{ClassInstance, ClassInstanceDesc, ClassLinkage};
pub use command_list::{CommandList, DeferredContext};
pub use compute::{
    BufferShaderResourceView, BufferUnorderedAccessView, ComputeShader, TextureUnorderedAccessView,
};
pub use context::{
    BlendDesc, BlendState, BlendTargetsDesc, ConservativeRasterizationMode, ConstantStage,
    DepthStencilDesc, DepthStencilState, OutputUav, OutputUavSlot, RasterizerDesc,
    RasterizerOptions, RasterizerState,
};
pub use features::{FeatureLevel, FeatureLimits, qualify_feature_level};
pub use geometry::GeometryShader;
pub use queries::{
    EventQuery, OcclusionPredicate, OcclusionQuery, PipelineStatisticsQuery,
    StreamOutputStatisticsQuery, TimestampDisjointData, TimestampDisjointQuery, TimestampQuery,
};
pub use resources::{
    Buffer, BufferBind, BufferDesc, BufferLayout, BufferMapping, BufferUsage, CpuAccess, MapMode,
};
pub use sampler::{SamplerDesc, SamplerOptions, SamplerState};
pub use shader::{InputElement, InputLayout, PixelShader, VertexShader};
pub use sharing::{
    KeyedMutex, PendingKeyedAcquire, SharedResourceAccess, SharedResourceHandle, SharedTextures,
};
pub use stream_output::{STREAM_OUTPUT_APPEND, StreamOutputElement, StreamOutputTarget};
pub use tessellation::{DomainShader, HullShader};
pub use texture::{
    DepthStencilView, DepthTextureFormat, ShaderResourceView, Texture1D, Texture1DDesc,
    Texture2DDesc, Texture3D, Texture3DDesc, TextureBind, TextureBox, TextureData, TextureMapping,
    TextureResource, TextureUsage, VolumeData, VolumeMapping,
};
pub use tiled::{
    TileCommand, TileCoordinate, TileCopyDirection, TileRange, TileRangeKind, TileRegion,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Error(pub u32);
pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    pub const INVALID_ARGUMENT: Self = Self(0x80070057);
    pub const OUT_OF_MEMORY: Self = Self(0x8007000e);
    pub const TOO_MANY_UNIQUE_STATE_OBJECTS: Self = Self(0x887c0001);
    pub const INVALID_CALL: Self = Self(0x887a0001);
    pub const UNSUPPORTED: Self = Self(0x887a0004);
    pub const DEVICE_REMOVED: Self = Self(0x887a0005);
    pub const DRIVER_INTERNAL_ERROR: Self = Self(dxgi::Error::DRIVER_INTERNAL_ERROR.0);
    pub const WAS_STILL_DRAWING: Self = Self(0x887a000a);
    pub const SDK_COMPONENT_MISSING: Self = Self(0x887a002d);
}

impl From<crate::direct3d::d3d12::Error> for Error {
    fn from(error: crate::direct3d::d3d12::Error) -> Self {
        Self(error.0)
    }
}

impl From<dxgi::Error> for Error {
    fn from(error: dxgi::Error) -> Self {
        Self(error.0)
    }
}

#[derive(Clone)]
pub struct Device(
    dxgi::Device,
    Rc<context::ContextState>,
    Rc<creation::Profile>,
);

impl Device {
    pub fn new(adapter: dxgi::Adapter, renderer: &impl Renderer) -> Self {
        let formats = queries::FormatSupport::for_renderer(renderer);
        Self::with_profile(
            adapter,
            renderer,
            creation::Profile::for_renderer(renderer, formats, None),
        )
    }

    /// Associate allocations and emulated shared handles with this host process.
    pub fn new_for_process(
        adapter: dxgi::Adapter,
        renderer: &impl Renderer,
        process: u64,
    ) -> Result<Self> {
        if process == 0 {
            return Err(Error::INVALID_ARGUMENT);
        }
        adapter.check_live()?;
        let device = Self::new(adapter, renderer);
        device.dxgi_device().check_live()?;
        device.dxgi_device().set_process(process);
        Ok(device)
    }

    fn with_profile(
        adapter: dxgi::Adapter,
        renderer: &impl Renderer,
        profile: creation::Profile,
    ) -> Self {
        let limits = crate::graphics::DeviceLimits {
            streams: renderer.modern_vertex_streams(),
            ..renderer.device_limits()
        };
        Self(
            dxgi::Device::new(adapter, renderer),
            Rc::new(context::ContextState::new(limits)),
            Rc::new(profile),
        )
    }

    pub fn same_object(&self, other: &Self) -> bool {
        self.0.same_device(&other.0)
    }

    pub fn dxgi_device(&self) -> &dxgi::Device {
        &self.0
    }

    pub fn immediate_context(&self) -> ImmediateContext {
        ImmediateContext(self.clone(), self.1.clone())
    }

    fn context_state(&self) -> &context::ContextState {
        &self.1
    }

    fn render_error(&self, error: RenderError) -> Error {
        if error == RenderError::InvalidCall {
            Error::INVALID_ARGUMENT
        } else {
            self.0.render_error(error).into()
        }
    }

    pub fn texture_from_back_buffer(&self, buffer: dxgi::BackBuffer) -> Result<Texture2D> {
        self.0.check_live()?;
        if !self.0.same_device(buffer.device()) {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(Texture2D {
            device: self.clone(),
            storage: TextureStorage::BackBuffer(buffer),
        })
    }

    pub fn open_shared_resource(
        &self,
        resources: &legacy::SharedResources,
        token: legacy::SharedToken,
    ) -> Result<Texture2D> {
        self.0.check_live()?;
        let adapter = self
            .0
            .adapter()
            .desc()
            .legacy_id()
            .ok_or(Error::UNSUPPORTED)?;
        let shared = SharedTextureLease::open(resources, token, adapter).map_err(|error| {
            if error == legacy::Error::NOT_AVAILABLE {
                Error::UNSUPPORTED
            } else {
                Error::INVALID_ARGUMENT
            }
        })?;
        self.0.check_backend(shared.backend())?;
        Ok(Texture2D {
            device: self.clone(),
            storage: TextureStorage::Shared(Rc::new(shared)),
        })
    }

    pub fn create_render_target_view(&self, resource: &Texture2D) -> Result<RenderTargetView> {
        self.create_render_target_view_at_mip(resource, 0)
    }

    pub fn create_render_target_view_at_mip(
        &self,
        resource: &Texture2D,
        mip: u32,
    ) -> Result<RenderTargetView> {
        self.create_render_target_view_at_layer(resource, mip, 0)
    }

    pub fn create_render_target_view_at_layer(
        &self,
        resource: &Texture2D,
        mip: u32,
        layer: u32,
    ) -> Result<RenderTargetView> {
        let end = layer.checked_add(1).ok_or(Error::INVALID_ARGUMENT)?;
        self.create_render_target_view_at_layers(resource, mip, layer..end)
    }

    pub fn create_render_target_view_at_layers(
        &self,
        resource: &Texture2D,
        mip: u32,
        layers: Range<u32>,
    ) -> Result<RenderTargetView> {
        if matches!(
            resource.format(),
            PixelFormat::Video(_) | PixelFormat::Typed(crate::graphics::TypedFormat::Rgb10A2XrBias)
        ) {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.create_render_target_view_dimension(
            resource,
            mip,
            layers,
            resource.storage.attachment_dimension(),
        )
    }

    fn create_render_target_view_dimension(
        &self,
        resource: &Texture2D,
        mip: u32,
        layers: Range<u32>,
        dimension: TextureDimension,
    ) -> Result<RenderTargetView> {
        self.0.check_live()?;
        if !self.same_object(&resource.device)
            || !resource.desc().bind.contains(TextureBind::RENDER_TARGET)
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.render_target_attachment(&resource.storage, mip, layers, dimension)
    }

    pub fn create_volume_render_target_view(
        &self,
        resource: &Texture3D,
        mip: u32,
        first_slice: u32,
        slices: u32,
    ) -> Result<RenderTargetView> {
        self.0.check_live()?;
        if !self.same_object(&resource.0)
            || !resource.desc().bind.contains(TextureBind::RENDER_TARGET)
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let layers = resource.slice_range(mip, first_slice, slices)?;
        self.render_target_attachment(
            &TextureStorage::Owned(resource.1.clone()),
            mip,
            layers,
            TextureDimension::D3,
        )
    }

    fn render_target_attachment(
        &self,
        resource: &TextureStorage,
        mip: u32,
        layers: Range<u32>,
        dimension: TextureDimension,
    ) -> Result<RenderTargetView> {
        Ok(RenderTargetView(
            self.clone(),
            Rc::new(AttachmentState::new(
                resource,
                mip,
                layers,
                dimension,
                DepthReadOnly::default(),
            )?),
        ))
    }
}

#[derive(Clone)]
pub struct Texture2D {
    device: Device,
    storage: TextureStorage,
}

#[derive(Clone)]
enum TextureStorage {
    BackBuffer(dxgi::BackBuffer),
    Shared(Rc<SharedTextureLease>),
    Owned(Rc<texture::Allocation>),
}

impl Texture2D {
    pub fn is_gdi_compatible(&self) -> bool {
        match &self.storage {
            TextureStorage::Owned(allocation) => allocation.gdi_compatible,
            TextureStorage::BackBuffer(buffer) => buffer.is_gdi_compatible(),
            TextureStorage::Shared(_) => false,
        }
    }

    pub fn device(&self) -> Device {
        self.device.clone()
    }

    pub fn same_object(&self, other: &Self) -> bool {
        match (&self.storage, &other.storage) {
            (TextureStorage::BackBuffer(a), TextureStorage::BackBuffer(b)) => a.same_object(b),
            (TextureStorage::Shared(a), TextureStorage::Shared(b)) => Rc::ptr_eq(a, b),
            (TextureStorage::Owned(a), TextureStorage::Owned(b)) => Rc::ptr_eq(a, b),
            _ => false,
        }
    }

    pub fn dimensions(&self) -> (u32, u32) {
        if let TextureStorage::Owned(owned) = &self.storage
            && matches!(owned.desc.format, PixelFormat::Video(_))
        {
            return (owned.desc.width, owned.desc.height);
        }
        (self.image().width(), self.image().height())
    }

    pub fn format(&self) -> PixelFormat {
        if let TextureStorage::Owned(owned) = &self.storage
            && matches!(owned.desc.format, PixelFormat::Video(_))
        {
            return owned.desc.format;
        }
        self.image().format()
    }

    fn is_writable(&self) -> bool {
        match &self.storage {
            TextureStorage::BackBuffer(buffer) => buffer.is_writable(),
            TextureStorage::Shared(_) => true,
            TextureStorage::Owned(owned) => owned.desc.bind.contains(TextureBind::RENDER_TARGET),
        }
    }

    fn image(&self) -> &Image {
        self.storage.image()
    }
}

impl TextureStorage {
    fn sample_pattern(&self) -> SamplePattern {
        match self {
            Self::Owned(owned) => owned.sample_pattern,
            Self::BackBuffer(buffer) => buffer.sample_pattern(),
            _ => SamplePattern::Default,
        }
    }

    fn image(&self) -> &Image {
        &self.levels()[0]
    }

    fn subresource(&self, mip: u32, layer: u32) -> Option<&Image> {
        match self {
            Self::Owned(owned) => owned.subresource(mip, layer),
            _ if mip == 0 && layer == 0 => Some(self.image()),
            _ => None,
        }
    }

    fn subresources(&self, mip: u32, layers: Range<u32>) -> Option<&[Image]> {
        match self {
            Self::Owned(owned) => owned.subresources(mip, layers),
            _ if mip == 0 && layers == (0..1) => Some(self.levels()),
            _ => None,
        }
    }

    fn attachment_dimension(&self) -> TextureDimension {
        use TextureDimension as D;
        match self.dimension() {
            D::Cube | D::CubeArray => D::D2Array,
            dimension => dimension,
        }
    }

    fn levels(&self) -> &[Image] {
        match self {
            Self::BackBuffer(buffer) => std::slice::from_ref(buffer.image()),
            Self::Shared(shared) => std::slice::from_ref(shared.image()),
            Self::Owned(owned) => &owned.levels,
        }
    }
}

enum AttachmentResource {
    Texture(TextureStorage),
    Buffer(buffer_target::Attachment),
}

struct AttachmentState {
    resource: AttachmentResource,
    mip: u32,
    layers: Range<u32>,
    dimension: TextureDimension,
    read_only: DepthReadOnly,
    interpretation: Option<Rc<[Image]>>,
}

impl AttachmentState {
    fn new(
        resource: &TextureStorage,
        mip: u32,
        layers: Range<u32>,
        dimension: TextureDimension,
        read_only: DepthReadOnly,
    ) -> Result<Self> {
        use TextureDimension as D;
        let family = |dimension| match dimension {
            D::D1 | D::D1Array => D::D1,
            D::D2 | D::D2Array => D::D2,
            D::D2Ms | D::D2MsArray => D::D2Ms,
            _ => D::D3,
        };
        if family(dimension) != family(resource.attachment_dimension())
            || matches!(dimension, D::D1 | D::D2 | D::D2Ms) && layers != (0..1)
            || resource.subresources(mip, layers.clone()).is_none()
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(Self {
            resource: AttachmentResource::Texture(resource.clone()),
            mip,
            layers,
            dimension,
            read_only,
            interpretation: None,
        })
    }

    fn image(&self) -> &Image {
        &self.images()[0]
    }

    fn images(&self) -> &[Image] {
        let Some(resource) = self.texture() else {
            return std::slice::from_ref(&self.buffer().unwrap().image);
        };
        if let Some(images) = &self.interpretation {
            return match resource {
                TextureStorage::BackBuffer(buffer) => {
                    std::slice::from_ref(&images[buffer.physical_index()])
                }
                _ => images,
            };
        }
        resource
            .subresources(self.mip, self.layers.clone())
            .expect("attachment subresources were validated")
    }

    fn texture(&self) -> Option<&TextureStorage> {
        match &self.resource {
            AttachmentResource::Texture(texture) => Some(texture),
            AttachmentResource::Buffer(_) => None,
        }
    }

    fn buffer(&self) -> Option<&buffer_target::Attachment> {
        match &self.resource {
            AttachmentResource::Buffer(buffer) => Some(buffer),
            AttachmentResource::Texture(_) => None,
        }
    }

    fn is_offered(&self) -> bool {
        self.buffer().map_or_else(
            || {
                matches!(self.texture(), Some(TextureStorage::Owned(owner)) if owner.inaccessible())
                    || self.images().iter().any(Image::is_offered)
            },
            |buffer| buffer.owner.is_offered(),
        )
    }

    fn sample_pattern(&self) -> SamplePattern {
        self.texture()
            .map_or(SamplePattern::Default, TextureStorage::sample_pattern)
    }

    fn reinterpret_color(&mut self, format: PixelFormat) -> Result<()> {
        if let Some(TextureStorage::Owned(allocation)) = self.texture()
            && matches!(allocation.desc.format, PixelFormat::Video(_))
        {
            let (plane, format) =
                allocation.video_view_format(format, crate::graphics::VideoView::RenderTarget)?;
            self.interpretation = Some(allocation.video_view_images(
                plane,
                format,
                self.mip..self.mip + 1,
                self.layers.clone(),
            )?);
            return Ok(());
        }
        if self.image().format() != format {
            let images = match self.texture() {
                Some(TextureStorage::BackBuffer(buffer)) => buffer.physical_images(),
                _ => self.images(),
            };
            self.interpretation = Some(texture::ColorFamily::view_images(images, format)?);
        }
        Ok(())
    }

    fn writes_view(&self, view: &texture::ViewState) -> bool {
        !self.read_only.contains(view.aspect())
            && self.texture().is_some_and(|resource| match resource {
                TextureStorage::Owned(allocation) => {
                    view.overlaps_subresources(allocation, self.mip, self.layers.clone())
                }
                _ => view.covers(self.image()),
            })
    }

    fn overlaps(&self, other: &Self) -> bool {
        match (self.buffer(), other.buffer()) {
            (Some(left), Some(right)) => left.overlaps(right),
            (None, None) => match other.texture() {
                Some(TextureStorage::Owned(allocation)) => {
                    self.overlaps_allocation(allocation, other.mip, &other.layers)
                }
                _ => self.image().id() == other.image().id(),
            },
            _ => false,
        }
    }

    fn overlaps_allocation(
        &self,
        allocation: &Rc<texture::Allocation>,
        mip: u32,
        layers: &Range<u32>,
    ) -> bool {
        matches!(self.texture(), Some(TextureStorage::Owned(owner)) if owner.same_backing(allocation))
            && self.mip == mip
            && self.layers.start < layers.end
            && layers.start < self.layers.end
    }
}

#[derive(Clone)]
pub struct RenderTargetView(Device, Rc<AttachmentState>);

impl RenderTargetView {
    pub fn resource(&self) -> TextureResource {
        if let Some(buffer) = self.1.buffer() {
            return TextureResource::Buffer(Buffer(self.0.clone(), buffer.owner.clone()));
        }
        let texture = self.1.texture().unwrap();
        if let TextureStorage::Owned(allocation) = texture
            && self.1.dimension == TextureDimension::D3
        {
            return TextureResource::Texture3D(Texture3D(self.0.clone(), allocation.clone()));
        }
        let resource = Texture2D {
            device: self.0.clone(),
            storage: texture.clone(),
        };
        if resource.is_one_dimensional() {
            TextureResource::Texture1D(resource)
        } else {
            TextureResource::Texture2D(resource)
        }
    }

    pub fn dimensions(&self) -> (u32, u32) {
        let image = self.1.image();
        (image.width(), image.height())
    }

    pub fn device(&self) -> Device {
        self.0.clone()
    }

    pub fn same_object(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.1, &other.1)
    }

    pub fn array_layers(&self) -> Range<u32> {
        self.1.layers.clone()
    }
}

#[derive(Clone)]
pub struct ImmediateContext(Device, Rc<context::ContextState>);

impl ImmediateContext {
    fn context_state(&self) -> &context::ContextState {
        &self.1
    }

    pub fn device(&self) -> Device {
        self.0.clone()
    }

    pub fn same_object(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.1, &other.1)
    }

    pub fn clear_render_target_view(
        &self,
        renderer: &mut impl Renderer,
        target: &RenderTargetView,
        color: [f32; 4],
    ) -> Result<()> {
        self.check_submission(renderer)?;
        if !self.0.same_object(&target.0) {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.clear_view(renderer, target, color, &[])
    }

    fn clear_view(
        &self,
        renderer: &mut impl Renderer,
        target: &RenderTargetView,
        color: [f32; 4],
        rects: &[Rect],
    ) -> Result<()> {
        if let Some(texture) = target.1.texture() {
            texture.check_keyed_access(self.0.context_state(), true)?;
        }
        let predicate = self.active_predication()?;
        if let Some(buffer) = target.1.buffer() {
            if buffer.owner.is_mapped() {
                return Err(Error::INVALID_CALL);
            }
            let (words, count) = buffer
                .format
                .buffer_view()
                .unwrap()
                .clear_pattern(color.map(f32::to_bits), true);
            let bytes = buffer.bytes();
            let stride = buffer.format.bytes_per_pixel();
            for range in revision1::buffer_clear_ranges(bytes, stride, rects) {
                renderer
                    .clear_modern_buffer_pattern(
                        &buffer.target.buffer,
                        range,
                        &words[..count],
                        predicate.as_ref(),
                    )
                    .map_err(|error| self.0.render_error(error))?;
            }
            self.context_state().buffer_updated(&buffer.owner);
            return Ok(());
        }
        for image in target.1.images() {
            let result = if let Some(predicate) = &predicate {
                renderer.mutate_texture_predicated(
                    crate::graphics::modern::TextureMutation::ClearColor(image, color, rects),
                    predicate,
                )
            } else {
                renderer.clear(Clear {
                    target: image,
                    depth: None,
                    rects,
                    color: Some(color),
                    z: None,
                    stencil: None,
                })
            };
            result.map_err(|error| self.0.render_error(error))?;
        }
        Ok(())
    }

    pub fn flush(&self, renderer: &mut impl Renderer) -> Result<()> {
        self.check_submission(renderer)?;
        renderer
            .submit_pending()
            .map_err(|error| self.0.render_error(error))?;
        if let Some(bridge) = &self.0.2.on12 {
            let marker = renderer
                .blit_completion()
                .map_err(|error| self.0.render_error(error))?;
            bridge.flush(marker);
        }
        Ok(())
    }
}
