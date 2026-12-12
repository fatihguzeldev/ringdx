use super::{
    Device, Error, FeatureLevel, ImmediateContext, Result, context::Bindings,
    creation::CREATE_DEVICE_SINGLETHREADED,
};
use crate::graphics::Renderer;
use std::{cell::RefCell, rc::Rc};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ContextInterface {
    Direct3D11,
    Direct3D11_1,
}

#[derive(Clone)]
pub struct DeviceContextState(Device, pub(super) Rc<SavedContext>);

pub(super) struct SavedContext {
    feature_level: Option<FeatureLevel>,
    interface: ContextInterface,
    inactive: RefCell<Bindings>,
}

impl SavedContext {
    fn new(feature_level: Option<FeatureLevel>, interface: ContextInterface) -> Rc<Self> {
        Rc::new(Self {
            feature_level,
            interface,
            inactive: RefCell::default(),
        })
    }
}

impl DeviceContextState {
    pub fn device(&self) -> Device {
        self.0.clone()
    }

    pub fn feature_level(&self) -> Option<FeatureLevel> {
        self.1.feature_level
    }

    pub fn interface(&self) -> ContextInterface {
        self.1.interface
    }

    pub fn same_object(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.1, &other.1)
    }
}

impl Device {
    pub fn create_context_state(
        &self,
        renderer: &impl Renderer,
        flags: u32,
        levels: &[u32],
        interface: ContextInterface,
    ) -> Result<DeviceContextState> {
        let prepared = self.prepare_context_state(renderer, flags, levels, interface)?;
        self.publish_context_state(&prepared);
        Ok(prepared)
    }

    pub(super) fn prepare_context_state(
        &self,
        renderer: &impl Renderer,
        flags: u32,
        levels: &[u32],
        interface: ContextInterface,
    ) -> Result<DeviceContextState> {
        self.dxgi_device().check_renderer(renderer)?;
        if flags & !1 != 0
            || flags & 1 == 0 && self.creation_flags() & CREATE_DEVICE_SINGLETHREADED != 0
            || levels.is_empty()
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let level = super::features::qualify_with_formats(renderer, Some(levels), &self.2.formats)?;
        Ok(DeviceContextState(
            self.clone(),
            SavedContext::new(Some(level), interface),
        ))
    }

    pub(super) fn publish_context_state(&self, state: &DeviceContextState) {
        self.2
            .resource_level
            .set(self.feature_level().max(state.feature_level()));
    }
}

impl ImmediateContext {
    pub fn execution_feature_level(&self) -> Option<FeatureLevel> {
        let context = self.context_state();
        context.replay_level.get().unwrap_or_else(|| {
            context
                .active_context
                .borrow()
                .as_ref()
                .map_or(self.0.2.level, |object| object.feature_level)
        })
    }

    pub fn swap_device_context_state(
        &self,
        next: &DeviceContextState,
    ) -> Result<DeviceContextState> {
        let previous = self.prepare_context_state_swap(next)?;
        self.apply_context_state_swap(next, previous.clone());
        Ok(previous)
    }

    pub(super) fn prepare_context_state_swap(
        &self,
        next: &DeviceContextState,
    ) -> Result<DeviceContextState> {
        self.0.dxgi_device().check_live()?;
        if !self.0.same_object(&next.0)
            || !std::ptr::eq(self.context_state(), self.0.context_state())
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let previous = self
            .context_state()
            .active_context
            .borrow()
            .clone()
            .unwrap_or_else(|| SavedContext::new(self.0.2.level, ContextInterface::Direct3D11));
        Ok(DeviceContextState(self.0.clone(), previous))
    }

    pub(super) fn apply_context_state_swap(
        &self,
        next: &DeviceContextState,
        previous: DeviceContextState,
    ) {
        if next.same_object(&previous) {
            return;
        }
        let context = self.context_state();
        let mut bindings = context.bindings.borrow_mut();
        bindings.discard_prepared();
        let mut loaded = std::mem::take(&mut *next.1.inactive.borrow_mut());
        loaded.unbind_offered();
        *previous.1.inactive.borrow_mut() = std::mem::replace(&mut *bindings, loaded);
        context.active_context.replace(Some(next.1.clone()));
    }
}

impl ImmediateContext {
    pub fn clear_render_target_rects(
        &self,
        renderer: &mut impl Renderer,
        view: &super::RenderTargetView,
        color: [f32; 4],
        rects: &[crate::graphics::SignedRect],
    ) -> Result<()> {
        self.check_submission(renderer)?;
        let target = ClearTarget::Color(view.clone());
        target.validate(&self.0)?;
        target.clear(self, renderer, color, Some(rects))
    }
}

pub(super) enum ClearTarget {
    Color(super::RenderTargetView),
    Depth(super::DepthStencilView),
    Buffer(super::BufferUnorderedAccessView),
    Texture(super::TextureUnorderedAccessView),
}

impl ClearTarget {
    pub(super) fn clear(
        &self,
        context: &ImmediateContext,
        renderer: &mut impl Renderer,
        color: [f32; 4],
        rects: Option<&[crate::graphics::SignedRect]>,
    ) -> Result<()> {
        use super::compute::UavClear;
        use crate::graphics::{PixelFormat, SignedRect};

        let (width, height, format, buffer) = match self {
            Self::Color(view) => {
                let image = view.1.image();
                (
                    image.width(),
                    image.height(),
                    image.format(),
                    view.1.buffer().is_some(),
                )
            }
            Self::Depth(view) => {
                let image = view.1.image();
                (image.width(), image.height(), image.format(), false)
            }
            Self::Buffer(view) => (
                view.elements().len() as u32,
                1,
                PixelFormat::Typed(
                    view.typed_format()
                        .unwrap_or(crate::graphics::TypedFormat::R32Uint),
                ),
                true,
            ),
            Self::Texture(view) => {
                let (width, height) = view.dimensions();
                (width, height, view.format(), false)
            }
        };
        let clipped;
        let rects = if let Some(rects) = rects {
            let bounds = SignedRect::new(0, 0, width as i32, height as i32);
            clipped = rects
                .iter()
                .filter_map(|rect| {
                    if buffer && rect.valid() && (rect.top != 0 || rect.bottom != 1) {
                        return None;
                    }
                    let rect = rect.intersection(bounds)?;
                    Some(crate::graphics::Rect {
                        left: rect.left as u32,
                        top: rect.top as u32,
                        right: rect.right as u32,
                        bottom: rect.bottom as u32,
                    })
                })
                .collect::<Vec<_>>();
            if clipped.is_empty() {
                return Ok(());
            }
            if clipped.iter().any(|rect| {
                rect.left == 0 && rect.top == 0 && rect.right == width && rect.bottom == height
            }) {
                &[]
            } else {
                clipped.as_slice()
            }
        } else {
            &[]
        };
        let color = color.map(|value| {
            if value.is_nan() {
                0.
            } else if matches!(format, PixelFormat::Typed(format) if format.is_integer()) {
                value.trunc()
            } else {
                value.clamp(-f32::MAX, f32::MAX)
            }
        });
        match self {
            Self::Color(view) => context.clear_view(renderer, view, color, rects),
            Self::Depth(view) => context.clear_depth_stencil_rects(
                renderer,
                view,
                Some(color[0].clamp(0., 1.)),
                None,
                rects,
            ),
            Self::Buffer(view) => {
                context.clear_buffer_uav_rects(renderer, view, UavClear::Float(color), rects)
            }
            Self::Texture(view) => {
                context.clear_texture_uav_rects(renderer, view, UavClear::Float(color), rects)
            }
        }
    }

    pub(super) fn validate(&self, device: &Device) -> Result<()> {
        use crate::graphics::modern::TextureDimension;

        device.dxgi_device().check_live()?;
        let owner = match self {
            Self::Color(view) if view.1.dimension != TextureDimension::D3 => view.device(),
            Self::Depth(view) if !view.1.image().format().has_stencil() => {
                if !device.supports_depth_only_clear_view() {
                    return Err(Error::UNSUPPORTED);
                }
                view.validate_clear(device, Some(0.), None)?;
                view.device()
            }
            Self::Buffer(view) => view.device(),
            Self::Texture(view) if view.dimension() != TextureDimension::D3 => view.device(),
            _ => return Err(Error::INVALID_ARGUMENT),
        };
        if !device.same_object(&owner) {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(())
    }
}

pub(super) fn buffer_clear_ranges(
    bytes: std::ops::Range<u32>,
    stride: u32,
    rects: &[crate::graphics::Rect],
) -> impl Iterator<Item = std::ops::Range<u32>> {
    let start = bytes.start;
    rects.is_empty().then_some(bytes).into_iter().chain(
        rects
            .iter()
            .map(move |rect| start + rect.left * stride..start + rect.right * stride),
    )
}

pub(super) fn discard_allowed(device: &Device, resource: &super::TextureResource) -> Result<()> {
    use super::{BufferUsage, TextureResource, TextureUsage};
    device.dxgi_device().check_live()?;
    let (owner, usage) = match resource {
        TextureResource::Buffer(buffer) => (
            buffer.device(),
            matches!(
                buffer.desc().usage,
                BufferUsage::Default | BufferUsage::Dynamic
            ),
        ),
        TextureResource::Texture1D(texture) | TextureResource::Texture2D(texture) => (
            texture.device(),
            matches!(
                texture.desc().usage,
                TextureUsage::Default | TextureUsage::Dynamic
            ),
        ),
        TextureResource::Texture3D(texture) => (
            texture.device(),
            matches!(
                texture.desc().usage,
                TextureUsage::Default | TextureUsage::Dynamic
            ),
        ),
    };
    if !usage || !device.same_object(&owner) {
        return Err(Error::INVALID_ARGUMENT);
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum CopyIntent {
    Preserve,
    NoOverwrite,
    Discard,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum DiscardKey {
    Buffer(u64),
    Image(u64),
    BackBuffer(usize, usize),
}

impl DiscardKey {
    pub(super) fn buffer(buffer: &super::Buffer) -> Self {
        Self::Buffer(buffer.1.memory.id())
    }

    pub(super) fn texture(texture: &super::Texture2D) -> Self {
        if let super::TextureStorage::BackBuffer(buffer) = &texture.storage {
            let (ordinal, owner) = buffer.native_owner();
            Self::BackBuffer(owner.as_ptr().cast::<()>() as usize, ordinal)
        } else {
            Self::Image(texture.image().id())
        }
    }

    pub(super) fn volume(texture: &super::Texture3D) -> Self {
        Self::Image(texture.1.levels[0].id())
    }

    pub(super) fn resource(resource: &super::TextureResource) -> Self {
        use super::TextureResource;
        match resource {
            TextureResource::Buffer(buffer) => Self::buffer(buffer),
            TextureResource::Texture1D(texture) | TextureResource::Texture2D(texture) => {
                Self::texture(texture)
            }
            TextureResource::Texture3D(texture) => Self::volume(texture),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        direct3d11::{BufferBind, BufferDesc, BufferUsage},
        dxgi,
        graphics::{Clear, Draw, RenderError},
    };

    struct Backend;

    impl Renderer for Backend {
        fn draw(&mut self, _: Draw<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }

        fn clear(&mut self, _: Clear<'_>) -> std::result::Result<(), RenderError> {
            unreachable!()
        }
    }

    #[test]
    fn deferred_no_overwrite_requires_discard_of_the_same_backing_in_this_list() {
        let factory = dxgi::Factory::new(vec![dxgi::AdapterDesc::new(0)]).unwrap();
        let device = Device::new(factory.enum_adapter(0).unwrap(), &Backend);
        let mut deferred = device.create_deferred_context().unwrap();
        let desc = BufferDesc {
            byte_width: 16,
            bind: BufferBind::VERTEX,
            usage: BufferUsage::Default,
        };
        let buffer = device.create_buffer(desc, None).unwrap();
        let other = device.create_buffer(desc, None).unwrap();
        let key = DiscardKey::buffer(&buffer);
        assert_eq!(
            deferred.record_copy_intent(CopyIntent::NoOverwrite, key, |_| unreachable!()),
            Err(Error::INVALID_ARGUMENT)
        );
        assert_eq!(
            deferred.record_copy_intent(CopyIntent::Discard, key, |_| Err(Error::INVALID_CALL)),
            Err(Error::INVALID_CALL)
        );
        assert_eq!(
            deferred.record_copy_intent(CopyIntent::NoOverwrite, key, |_| unreachable!()),
            Err(Error::INVALID_ARGUMENT)
        );
        deferred
            .record_discard_hint(super::super::TextureResource::Buffer(other))
            .unwrap();
        assert_eq!(
            deferred.record_copy_intent(CopyIntent::NoOverwrite, key, |_| unreachable!()),
            Err(Error::INVALID_ARGUMENT)
        );
        deferred
            .record_discard_hint(super::super::TextureResource::Buffer(buffer.clone()))
            .unwrap();
        deferred
            .record_copy_intent(
                CopyIntent::NoOverwrite,
                DiscardKey::buffer(&buffer.clone()),
                |context| context.update_buffer_region(&buffer, 4, &[1, 2, 3, 4]),
            )
            .unwrap();
        deferred.finish_command_list_with_state(true).unwrap();
        assert_eq!(
            deferred.record_copy_intent(CopyIntent::NoOverwrite, key, |_| unreachable!()),
            Err(Error::INVALID_ARGUMENT)
        );
    }
}
