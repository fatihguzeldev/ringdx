use super::{Color, Command, CommandList, Error, Rc, Rect, ResourceState as S, Result, Texture};
use crate::{
    direct3d::d3d12::state::GroupStates,
    graphics::{
        Image, PixelFormat, Renderer,
        modern::{
            Predicate, ResolveMode, ResolveRegion, SamplePositions, TextureAspect, TextureMutation,
        },
    },
};

// A depth/stencil plane copy preserves every sample like DECOMPRESS,
// but it requires COPY states and never permits an in-place operation.
#[derive(Clone, Copy)]
enum Operation {
    Copy,
    Full,
    Resolve(ResolveMode),
    Pass(ResolveMode, S),
}

pub(in crate::direct3d::d3d12) struct Resolve {
    source: Rc<Color>,
    dest: Rc<Color>,
    source_image: Image,
    dest_image: Image,
    region: Rect,
    origin: [u32; 2],
    aspect: TextureAspect,
    operation: Operation,
}

impl Texture {
    // Select the requested member while the resource still carries its DXGI family.
    fn resolve_plane(
        &self,
        index: u32,
        dxgi: u32,
    ) -> Result<(Texture, TextureAspect, PixelFormat)> {
        if dxgi == 0 || self.layout().dimension != 3 {
            return Err(Error::INVALID_ARGUMENT);
        }
        let (index, aspect) = self.plane_index(index)?;
        let format = if aspect == TextureAspect::Color {
            self.view_format(dxgi)?
        } else {
            if dxgi != self.attachment_format() && self.aspect(dxgi)? != aspect {
                return Err(Error::INVALID_ARGUMENT);
            }
            self.format()
        };
        Ok((self.subresource(index)?, aspect, format))
    }
}

impl CommandList {
    pub fn resolve_subresource(&mut self, dest: &Texture, source: &Texture) {
        self.record_region(
            dest,
            [0, 0],
            source,
            source.color.image.bounds(),
            (TextureAspect::Color, None),
            Operation::Full,
        );
    }

    pub(crate) fn resolve_typed(
        &mut self,
        dest: (&Texture, u32),
        source: (&Texture, u32),
        format: u32,
        region: Option<([u32; 2], Option<Rect>, ResolveMode)>,
    ) -> Result<()> {
        let (dest, aspect, to) = dest.0.resolve_plane(dest.1, format)?;
        let (source, from, view) = source.0.resolve_plane(source.1, format)?;
        if aspect != from || to != view {
            return Err(Error::INVALID_ARGUMENT);
        }
        let (origin, rect, operation) = match region {
            None => ([0, 0], None, Operation::Full),
            Some((origin, rect, mode)) => (origin, rect, Operation::Resolve(mode)),
        };
        self.record_region(
            &dest,
            origin,
            &source,
            rect.unwrap_or_else(|| source.color.image.bounds()),
            (aspect, Some(view)),
            operation,
        );
        Ok(())
    }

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
            (aspect, None),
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
        self.record_region(
            dest,
            origin,
            source,
            region,
            (aspect, None),
            Operation::Copy,
        );
    }

    fn record_region(
        &mut self,
        dest: &Texture,
        origin: [u32; 2],
        source: &Texture,
        region: Rect,
        (aspect, view): (TextureAspect, Option<PixelFormat>),
        operation: Operation,
    ) {
        self.record((|| {
            let permitted = match operation {
                Operation::Full => {
                    self.direct_image(source)
                        && self.direct_image(dest)
                        && aspect == TextureAspect::Color
                        && source.extent() == dest.extent()
                }
                Operation::Resolve(_) | Operation::Pass(..) => {
                    self.direct_image(source) && self.direct_image(dest)
                }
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
                source_image: source.color.view_image(view.unwrap_or(source.format()))?,
                dest_image: dest.color.view_image(view.unwrap_or(dest.format()))?,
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
            source: &self.source_image,
            dest: &self.dest_image,
            region: self.region,
            origin: self.origin,
            aspect: self.aspect,
            mode: match self.operation {
                Operation::Copy => ResolveMode::Decompress,
                Operation::Full => ResolveMode::Average,
                Operation::Resolve(mode) | Operation::Pass(mode, _) => mode,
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
            Operation::Pass(_, state) => (state, S::RESOLVE_DEST),
            Operation::Full | Operation::Resolve(_) => (S::RESOLVE_SOURCE, S::RESOLVE_DEST),
        };
        states.access_pass(self.source.tracking_for(self.aspect), from)?;
        if self.aspect == TextureAspect::Depth {
            states.check_depth(&self.source, positions)?;
        }
        // An in-place decompress only requires RESOLVE_SOURCE. The storage
        // here is already addressable by sample, so it needs no physical copy.
        if self.source.image.id() == self.dest.image.id() {
            return Ok(());
        }
        states.access(self.dest.tracking_for(self.aspect), to)?;
        let request = self.request();
        if !matches!(self.operation, Operation::Full) && !renderer.supports_resolve_region(request)
        {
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
        if matches!(self.operation, Operation::Full) {
            let source = &self.source_image;
            let dest = &self.dest_image;
            if let Some(test) = predicate {
                renderer
                    .mutate_texture_predicated(TextureMutation::Resolve { source, dest }, test)?;
            } else {
                renderer.resolve_color(source, dest)?;
            }
        } else if self.source.image.id() != self.dest.image.id() {
            renderer.resolve_region(self.request(), predicate)?;
        }
        Ok(())
    }
}

impl super::super::pass::Resolve {
    // Resolve the captured view in its attachment state. A pass never
    // implicitly transitions the source to RESOLVE_SOURCE.
    pub(in crate::direct3d::d3d12) fn append(
        self,
        view: &super::super::Attachment,
        aspect: TextureAspect,
        state: S,
        out: &mut Vec<Command>,
    ) -> Result<()> {
        if self.regions.is_empty()
            || !self
                .source
                .dxgi_device()
                .same_device(self.dest.dxgi_device())
            || self.source.sample_count() == 1
            || self.dest.sample_count() != 1
            || state == S::DEPTH_READ && !self.preserve
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        let mut available: std::collections::HashSet<_> =
            view.textures().map(|t| Rc::as_ptr(&t.color)).collect();
        for r in self.regions {
            let (src, from, format) = self.source.resolve_plane(r.source, self.format)?;
            let (dst, to, target) = self.dest.resolve_plane(r.dest, self.format)?;
            if !available.remove(&Rc::as_ptr(&src.color))
                || from != aspect
                || to != aspect
                || format != target
                || format != view.image().format()
            {
                return Err(Error::INVALID_ARGUMENT);
            }
            let op = Resolve {
                source: src.color.clone(),
                dest: dst.color.clone(),
                source_image: src.color.view_image(format)?,
                dest_image: dst.color.view_image(format)?,
                region: r.rect,
                origin: r.origin,
                aspect,
                operation: Operation::Pass(self.mode, state),
            };
            op.request().extent().ok_or(Error::INVALID_ARGUMENT)?;
            out.push(Command::ResolveRegion(op));
            if !self.preserve && aspect == TextureAspect::Depth {
                out.push(Command::Access(
                    super::Resource::Color(src.color),
                    state,
                    true,
                ));
            }
        }
        Ok(())
    }
}
