use super::{Color, Command, CommandList, Error, Rc, Rect, ResourceState as S, Result, Texture};
use crate::{
    direct3d::d3d12::state::GroupStates,
    graphics::{
        Renderer,
        modern::{Predicate, ResolveMode, ResolveRegion, SamplePositions, TextureAspect},
    },
};

pub(in crate::direct3d::d3d12) struct Resolve {
    source: Rc<Color>,
    dest: Rc<Color>,
    region: Rect,
    origin: [u32; 2],
    aspect: TextureAspect,
    mode: ResolveMode,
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
        self.record((|| {
            if !self.direct_image(source)
                || !self.direct_image(dest)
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
                region: region.unwrap_or_else(|| source.color.image.bounds()),
                origin,
                aspect,
                mode,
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
            mode: self.mode,
        }
    }

    pub(in crate::direct3d::d3d12) fn preflight<'a>(
        &'a self,
        states: &mut GroupStates<'a>,
        positions: Option<&SamplePositions>,
        predicated: bool,
    ) -> Result<()> {
        states.access(&self.source.tracking, S::RESOLVE_SOURCE)?;
        if self.aspect == TextureAspect::Depth {
            states.check_depth(&self.source, positions)?;
        }
        // An in-place decompress only requires RESOLVE_SOURCE. The storage
        // here is already addressable by sample, so it needs no physical copy.
        if self.source.image.id() == self.dest.image.id() {
            return Ok(());
        }
        states.access(&self.dest.tracking, S::RESOLVE_DEST)?;
        if self.aspect == TextureAspect::Depth {
            let next = if self.mode == ResolveMode::Decompress {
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
