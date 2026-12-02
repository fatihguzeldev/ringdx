use crate::{
    direct3d::programmed::{self as legacy, interop::SharedTextureLease},
    dxgi,
    graphics::{
        Clear, Image, PixelFormat, RenderError, Renderer,
        modern::{DepthReadOnly, SamplePattern, TextureDimension},
    },
};
use std::rc::Rc;

#[cfg(test)]
#[allow(dead_code)]
#[path = "../../tests/support/dxbc.rs"]
mod test_dxbc;

type WeakNative = std::rc::Weak<dyn std::any::Any>;

fn weak_native<T: 'static>(owner: &Rc<T>) -> WeakNative {
    Rc::<T>::downgrade(owner)
}

pub mod abi;
mod class_linkage;
mod command_list;
mod compute;
mod context;
pub mod creation;
mod features;
mod geometry;
pub mod queries;
mod resources;
mod sampler;
mod shader;
mod state_cache;
mod stream_output;
mod tessellation;
mod texture;
pub use crate::{
    graphics::{StreamOutputStatistics, modern::Adjacency},
    shaders::dxbc::CounterMode as UavCounter,
};
pub use class_linkage::{ClassInstance, ClassInstanceDesc, ClassLinkage};
pub use command_list::{CommandList, DeferredContext};
pub use compute::{
    BufferShaderResourceView, BufferUnorderedAccessView, ComputeShader, TextureUnorderedAccessView,
};
pub use context::{
    BlendDesc, BlendState, BlendTargetsDesc, DepthStencilDesc, DepthStencilState, OutputUav,
    OutputUavSlot, RasterizerDesc, RasterizerOptions, RasterizerState,
};
pub use features::{FeatureLevel, FeatureLimits, qualify_feature_level};
pub use geometry::GeometryShader;
pub use queries::{
    EventQuery, OcclusionPredicate, OcclusionQuery, StreamOutputStatisticsQuery,
    TimestampDisjointData, TimestampDisjointQuery, TimestampQuery,
};
pub use resources::{
    Buffer, BufferBind, BufferDesc, BufferLayout, BufferMapping, BufferUsage, CpuAccess, MapMode,
};
pub use sampler::{SamplerDesc, SamplerOptions, SamplerState};
pub use shader::{InputElement, InputLayout, PixelShader, VertexShader};
pub use stream_output::{STREAM_OUTPUT_APPEND, StreamOutputElement, StreamOutputTarget};
pub use tessellation::{DomainShader, HullShader};
pub use texture::{
    DepthStencilView, DepthTextureFormat, ShaderResourceView, Texture1D, Texture1DDesc,
    Texture2DDesc, Texture3D, Texture3DDesc, TextureBind, TextureBox, TextureData, TextureMapping,
    TextureResource, TextureUsage, VolumeData,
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
    pub const WAS_STILL_DRAWING: Self = Self(0x887a000a);
    pub const SDK_COMPONENT_MISSING: Self = Self(0x887a002d);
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
        Self::with_profile(adapter, renderer, creation::Profile::for_renderer(renderer))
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
        self.0.check_live()?;
        if !self.same_object(&resource.device)
            || !resource.is_writable()
            || resource.storage.subresource(mip, layer).is_none()
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(RenderTargetView(
            self.clone(),
            Rc::new(AttachmentState {
                resource: resource.storage.clone(),
                mip,
                layer,
                read_only: DepthReadOnly::default(),
            }),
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
        (self.image().width(), self.image().height())
    }

    pub fn format(&self) -> PixelFormat {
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

    fn levels(&self) -> &[Image] {
        match self {
            Self::BackBuffer(buffer) => std::slice::from_ref(buffer.image()),
            Self::Shared(shared) => std::slice::from_ref(shared.image()),
            Self::Owned(owned) => &owned.levels,
        }
    }
}

struct AttachmentState {
    resource: TextureStorage,
    mip: u32,
    layer: u32,
    read_only: DepthReadOnly,
}

impl AttachmentState {
    fn image(&self) -> &Image {
        self.resource
            .subresource(self.mip, self.layer)
            .expect("attachment subresource was validated")
    }

    fn writes_view(&self, view: &texture::ViewState) -> bool {
        view.covers(self.image()) && !self.read_only.contains(view.aspect())
    }

    fn dimension(&self) -> TextureDimension {
        use TextureDimension as D;
        match self.resource.dimension() {
            D::Cube | D::CubeArray => D::D2Array,
            dimension => dimension,
        }
    }
}

#[derive(Clone)]
pub struct RenderTargetView(Device, Rc<AttachmentState>);

impl RenderTargetView {
    pub fn resource(&self) -> Texture2D {
        Texture2D {
            device: self.0.clone(),
            storage: self.1.resource.clone(),
        }
    }

    pub fn device(&self) -> Device {
        self.0.clone()
    }

    pub fn same_object(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.1, &other.1)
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
        self.0.dxgi_device().check_renderer(renderer)?;
        if !self.0.same_object(&target.0) {
            return Err(Error::INVALID_ARGUMENT);
        }
        self.clear_view(renderer, target, color)
    }

    fn clear_view(
        &self,
        renderer: &mut impl Renderer,
        target: &RenderTargetView,
        color: [f32; 4],
    ) -> Result<()> {
        if let Some(predicate) = self.active_predication()? {
            return renderer
                .mutate_texture_predicated(
                    crate::graphics::modern::TextureMutation::ClearColor(target.1.image(), color),
                    &predicate,
                )
                .map_err(|error| self.0.render_error(error));
        }
        renderer
            .clear(Clear {
                target: target.1.image(),
                depth: None,
                rects: &[],
                color: Some(color),
                z: None,
                stencil: None,
            })
            .map_err(|error| self.0.render_error(error))
    }

    pub fn flush(&self, renderer: &mut impl Renderer) -> Result<()> {
        self.0.dxgi_device().check_renderer(renderer)?;
        renderer
            .submit_pending()
            .map_err(|error| self.0.render_error(error))
    }
}
