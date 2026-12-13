use super::{Color, Command, CommandList, Error, Rc, Rect, ResourceState as S, Result, Texture};
use crate::{
    direct3d::d3d12::state::GroupStates,
    graphics::{
        Renderer,
        modern::{Predicate, ResolveMode, ResolveRegion, SamplePositions, TextureAspect},
    },
};

// A depth/stencil plane copy preserves every sample like DECOMPRESS,
// but it requires COPY states and never permits an in-place operation.
#[derive(Clone, Copy)]
enum Operation {
    Copy,
    Resolve(ResolveMode),
}

pub(in crate::direct3d::d3d12) struct Resolve {
    source: Rc<Color>,
    dest: Rc<Color>,
    region: Rect,
    origin: [u32; 2],
    aspect: TextureAspect,
    operation: Operation,
}

impl CommandList {
    pub fn resolve_subresource_region(
        &mut self,
        dest: &Texture,
        origin: [u32; 2],
        source: &Texture,
        region: Option<Rect>,
        aspect: TextureAspect,
        mode: ResolveMode,
    ) {
        self.record_region(
            dest,
            origin,
            source,
            region.unwrap_or_else(|| source.color.image.bounds()),
            aspect,
            Operation::Resolve(mode),
        );
    }

    pub fn copy_depth_stencil_plane(
        &mut self,
        dest: &Texture,
        origin: [u32; 2],
        source: &Texture,
        region: Rect,
        aspect: TextureAspect,
    ) {
        self.record_region(dest, origin, source, region, aspect, Operation::Copy);
    }

    fn record_region(
        &mut self,
        dest: &Texture,
        origin: [u32; 2],
        source: &Texture,
        region: Rect,
        aspect: TextureAspect,
        operation: Operation,
    ) {
        self.record((|| {
            let permitted = match operation {
                Operation::Resolve(_) => self.direct_image(source) && self.direct_image(dest),
                Operation::Copy => {
                    self.kind() != super::QueueType::Bundle
                        && aspect != TextureAspect::Color
                        && source.color.image.id() != dest.color.image.id()
                        && self.device().same_device(source.dxgi_device())
                        && self.device().same_device(dest.dxgi_device())
                }
            };
            if !permitted
                || source.layout().dimension != 3
                || dest.layout().dimension != 3
                || source.format().block_extent() != 1
                || source.color.image.id() == dest.color.image.id() && !source.same_object(dest)
            {
                return Err(Error::INVALID_ARGUMENT);
            }
            let resolve = Resolve {
                source: source.color.clone(),
                dest: dest.color.clone(),
                region,
                origin,
                aspect,
                operation,
            };
            resolve.request().extent().ok_or(Error::INVALID_ARGUMENT)?;
            Ok(Command::ResolveRegion(resolve))
        })());
    }
}

impl Resolve {
    fn request(&self) -> ResolveRegion<'_> {
        ResolveRegion {
            source: &self.source.image,
            dest: &self.dest.image,
            region: self.region,
            origin: self.origin,
            aspect: self.aspect,
            mode: match self.operation {
                Operation::Copy => ResolveMode::Decompress,
                Operation::Resolve(mode) => mode,
            },
        }
    }

    pub(in crate::direct3d::d3d12) fn preflight<'a>(
        &'a self,
        renderer: &impl Renderer,
        states: &mut GroupStates<'a>,
        positions: Option<&SamplePositions>,
        predicated: bool,
    ) -> Result<()> {
        let (from, to) = match self.operation {
            Operation::Copy => (S::COPY_SOURCE, S::COPY_DEST),
            Operation::Resolve(_) => (S::RESOLVE_SOURCE, S::RESOLVE_DEST),
        };
        states.access(&self.source.tracking, from)?;
        if self.aspect == TextureAspect::Depth {
            states.check_depth(&self.source, positions)?;
        }
        // An in-place decompress only requires RESOLVE_SOURCE. The storage
        // here is already addressable by sample, so it needs no physical copy.
        if self.source.image.id() == self.dest.image.id() {
            return Ok(());
        }
        states.access(&self.dest.tracking, to)?;
        let request = self.request();
        if !renderer.supports_resolve_region(request) {
            return Err(Error::UNSUPPORTED);
        }
        if self.aspect == TextureAspect::Depth {
            let next = if request.mode == ResolveMode::Decompress {
                positions
            } else {
                None
            };
            states.set_depth(&self.dest, next, predicated)?;
        }
        Ok(())
    }

    pub(in crate::direct3d::d3d12) fn encode(
        &self,
        renderer: &mut impl Renderer,
        predicate: Option<&Predicate>,
    ) -> Result<()> {
        if self.source.image.id() != self.dest.image.id() {
            renderer.resolve_region(self.request(), predicate)?;
        }
        Ok(())
    }
}
