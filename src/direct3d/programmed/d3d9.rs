use serde::{Deserialize, Serialize};

use std::rc::Rc;

use crate::graphics::{
    Clear, Command, Graphics, Occlusion, PixelData, PixelFormat, Rect, Scale, TextureDesc,
};

use super::query::{QueryData, QueryKind};
use super::resources::ResourceKind;
use super::{CopyImage, Error, Handle, Pool, Response, Result, Session, Usage, Version};

const STREAM_COUNT: usize = 8;
pub const STREAM_INDEXED_DATA: u32 = 1 << 30;
pub const STREAM_INSTANCE_DATA: u32 = 1 << 31;
const STREAM_FLAGS: u32 = STREAM_INDEXED_DATA | STREAM_INSTANCE_DATA;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) enum StreamFrequency {
    #[default]
    PerVertex,
    IndexedInstances(u32),
    PerInstance(u32),
    RepeatedVertices(u32),
}

impl StreamFrequency {
    pub fn decode(stream: u32, raw: u32) -> Result<Self> {
        if stream >= STREAM_COUNT as u32 {
            return Err(Error::INVALID_CALL);
        }
        let count = raw & !STREAM_FLAGS;
        if count == 0 {
            return Err(Error::INVALID_CALL);
        }
        match raw & STREAM_FLAGS {
            0 if count == 1 => Ok(Self::PerVertex),
            STREAM_INDEXED_DATA if stream == 0 => Ok(Self::IndexedInstances(count)),
            STREAM_INSTANCE_DATA if stream != 0 => Ok(Self::PerInstance(count)),
            0 if stream != 0 => Ok(Self::RepeatedVertices(count)),
            _ => Err(Error::INVALID_CALL),
        }
    }

    pub fn raw(self) -> u32 {
        match self {
            Self::PerVertex => 1,
            Self::IndexedInstances(count) => STREAM_INDEXED_DATA | count,
            Self::PerInstance(divisor) => STREAM_INSTANCE_DATA | divisor,
            Self::RepeatedVertices(divisor) => divisor,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum D3d9Request {
    CreateDepthStencilSurface {
        device: Handle,
        spec: super::ImageSpec,
        #[serde(default)]
        discard: bool,
    },
    CreateVertexBuffer {
        device: Handle,
        size: u32,
        #[serde(default)]
        fvf: u32,
        pool: Pool,
        #[serde(default)]
        usage: Usage,
    },
    ProcessVertices {
        device: Handle,
        source_start: u32,
        destination_index: u32,
        count: u32,
        destination: Handle,
        #[serde(default)]
        output_declaration: Option<Handle>,
        #[serde(default)]
        flags: u32,
    },
    TestCooperativeLevel {
        device: Handle,
    },
    UpdateSurface {
        device: Handle,
        source: Handle,
        #[serde(default)]
        source_rect: Option<Rect>,
        target: Handle,
        #[serde(default)]
        destination: Option<SurfacePoint>,
    },
    StretchRect {
        device: Handle,
        source: Handle,
        #[serde(default)]
        source_rect: Option<Rect>,
        target: Handle,
        #[serde(default)]
        target_rect: Option<Rect>,
        #[serde(default)]
        filter: u32,
    },
    ColorFill {
        device: Handle,
        target: Handle,
        #[serde(default)]
        rect: Option<Rect>,
        color: u32,
    },
    GetRenderTargetData {
        device: Handle,
        source: Handle,
        target: Handle,
    },
    GetFrontBufferData {
        device: Handle,
        #[serde(default)]
        swap_chain: Option<Handle>,
        target: Handle,
    },
    SetStreamSourceFreq {
        device: Handle,
        stream: u32,
        setting: u32,
    },
    GetStreamSourceFreq {
        device: Handle,
        stream: u32,
    },
    CheckQuerySupport {
        device: Handle,
        kind: QueryKind,
    },
    CreateQuery {
        device: Handle,
        kind: QueryKind,
    },
    GetQueryKind {
        query: Handle,
    },
    GetQueryDevice {
        query: Handle,
    },
    GetQueryDataSize {
        query: Handle,
    },
    IssueQuery {
        query: Handle,
        flags: u32,
    },
    GetQueryData {
        query: Handle,
        #[serde(default)]
        size: u32,
        #[serde(default)]
        flags: u32,
    },
    RetainQuery {
        query: Handle,
    },
    ReleaseQuery {
        query: Handle,
    },
}

impl D3d9Request {
    pub(super) fn can_suspend(&self) -> bool {
        matches!(
            self,
            Self::ProcessVertices { .. }
                | Self::GetRenderTargetData { .. }
                | Self::GetFrontBufferData { .. }
                | Self::UpdateSurface { .. }
        )
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize)]
pub struct SurfacePoint {
    pub x: i32,
    pub y: i32,
}

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum D3d9Response {
    Number(u32),
    Bool(bool),
    Handle(Handle),
    QueryKind(QueryKind),
    QueryData(QueryData),
    #[serde(rename = "query_data")]
    WideQueryData(super::query::WideQueryData),
    Unit,
}

impl Session {
    pub(super) fn call_d3d9(
        &mut self,
        graphics: &mut Graphics,
        request: D3d9Request,
    ) -> Result<Response> {
        let response = match request {
            D3d9Request::CreateDepthStencilSurface {
                device,
                spec,
                discard,
            } => {
                self.check_d3d9(device)?;
                if !spec.surface
                    || spec.pool != Pool::Default
                    || spec.usage.0 != Usage::DEPTH_STENCIL
                    || !spec.desc.format.is_depth()
                {
                    return Err(Error::INVALID_CALL);
                }
                let handle = self.create_image(graphics, device, spec)?;
                self.resources.get_mut(handle.0).unwrap().discard_depth = discard;
                D3d9Response::Handle(handle)
            }
            D3d9Request::CreateVertexBuffer {
                device,
                size,
                fvf,
                pool,
                usage,
            } => {
                self.check_d3d9(device)?;
                D3d9Response::Handle(
                    self.create_vertex_buffer(graphics, device, size, fvf, pool, usage)?,
                )
            }
            D3d9Request::ProcessVertices {
                device,
                source_start,
                destination_index,
                count,
                destination,
                output_declaration,
                flags,
            } => {
                self.check_d3d9(device)?;
                self.process_vertices(
                    graphics,
                    device,
                    super::process::ProcessVertices {
                        source_start,
                        destination_index,
                        count,
                        destination,
                        output_declaration,
                        flags,
                    },
                )?;
                D3d9Response::Unit
            }
            D3d9Request::TestCooperativeLevel { device } => {
                self.check_d3d9(device)?;
                let device = self.device(device)?;
                if !device.version.is_ex() {
                    device.state.check()?;
                }
                D3d9Response::Unit
            }
            D3d9Request::UpdateSurface {
                device,
                source,
                source_rect,
                target,
                destination,
            } => {
                self.check_d3d9_operational(device)?;
                let (source_desc, source_pool, _) = self.d3d9_surface(device, source)?;
                let (target_desc, target_pool, _) = self.d3d9_surface(device, target)?;
                let source_rect = source_rect.unwrap_or(source_desc.rect());
                let point = destination.unwrap_or(SurfacePoint { x: 0, y: 0 });
                let end = |origin: i32, size: u32| {
                    origin
                        .checked_add(i32::try_from(size).ok()?)
                        .filter(|_| origin >= 0)
                };
                let target_rect = Rect::new(
                    point.x,
                    point.y,
                    end(point.x, source_rect.width()).ok_or(Error::INVALID_CALL)?,
                    end(point.y, source_rect.height()).ok_or(Error::INVALID_CALL)?,
                );
                if source_desc.format.is_lockable_plane() || target_desc.format.is_lockable_plane()
                {
                    self.update_depth_plane(
                        graphics,
                        device,
                        source,
                        source_rect,
                        target,
                        target_rect,
                    )?;
                    return Ok(Response::D3d9(D3d9Response::Unit));
                }
                if source_pool != Pool::SystemMem || target_pool != Pool::Default {
                    return Err(Error::INVALID_CALL);
                }
                self.copy_d3d9_surface(
                    graphics,
                    device,
                    source,
                    Some(source_rect),
                    target,
                    Some(target_rect),
                )?;
                D3d9Response::Unit
            }
            D3d9Request::StretchRect {
                device,
                source,
                source_rect,
                target,
                target_rect,
                filter,
            } => {
                self.check_d3d9_operational(device)?;
                let (source_desc, source_pool, source_usage) = self.d3d9_surface(device, source)?;
                let (target_desc, target_pool, target_usage) = self.d3d9_surface(device, target)?;
                let source_image = self.image(source, device)?;
                let target_image = self.image(target, device)?;
                if source_pool != Pool::Default
                    || target_pool != Pool::Default
                    || Rc::ptr_eq(source_image.level(0)?, target_image.level(0)?)
                    || source_image.locked()
                    || target_image.locked()
                    || filter > 2
                {
                    return Err(Error::INVALID_CALL);
                }
                if source_desc.format.is_depth() || target_desc.format.is_depth() {
                    if self.device(device)?.scene
                        || source_rect.is_some_and(|r| r != source_desc.rect())
                        || target_rect.is_some_and(|r| r != target_desc.rect())
                        || source_desc != target_desc
                        || filter != 0
                        || !source_usage.has(Usage::DEPTH_STENCIL)
                        || !target_usage.has(Usage::DEPTH_STENCIL)
                    {
                        return Err(Error::INVALID_CALL);
                    }
                    let source_resource = self.resource(source, device)?;
                    let target_resource = self.resource(target, device)?;
                    if source_resource.container.is_some()
                        || target_resource.container.is_some()
                        || source_resource.discard_depth
                        || target_resource.discard_depth
                    {
                        return Err(Error::INVALID_CALL);
                    }
                    let source = source_image.texture(0)?;
                    let target = target_image.texture(0)?;
                    if source.sample_count() != target.sample_count() {
                        return Err(Error::INVALID_CALL);
                    }
                    graphics.record(Command::CopyDepthStencil { source, target });
                    return Ok(Response::D3d9(D3d9Response::Unit));
                }
                let source_rect = source_rect.unwrap_or(source_desc.rect());
                let target_rect = target_rect.unwrap_or(target_desc.rect());
                if target_image.texture(0)?.sample_count() > 1
                    || source_image.texture(0)?.sample_count() > 1
                        && (source_rect != source_desc.rect()
                            || target_rect != target_desc.rect()
                            || source_desc != target_desc
                            || filter != 0)
                {
                    return Err(Error::INVALID_CALL);
                }
                let scaled = (source_rect.width(), source_rect.height())
                    != (target_rect.width(), target_rect.height());
                if !source_desc.rect().contains(source_rect)
                    || !target_desc.rect().contains(target_rect)
                    || scaled && !target_usage.has(Usage::RENDER_TARGET)
                    || source_usage.has(Usage::RENDER_TARGET)
                        && !target_usage.has(Usage::RENDER_TARGET)
                {
                    return Err(Error::INVALID_CALL);
                }
                if source_desc.format != target_desc.format {
                    return Err(Error::NOT_AVAILABLE);
                }
                if filter == 2 && scaled {
                    if !matches!(
                        source_desc.format,
                        PixelFormat::Xrgb8888 | PixelFormat::Argb8888 | PixelFormat::Rgba8888
                    ) {
                        return Err(Error::NOT_AVAILABLE);
                    }
                    graphics.record(Command::Scale(Scale {
                        source: source_image.texture(0)?,
                        target: target_image.texture(0)?,
                        source_rect,
                        target_rect,
                    }));
                } else {
                    self.copy_d3d9_surface(
                        graphics,
                        device,
                        source,
                        Some(source_rect),
                        target,
                        Some(target_rect),
                    )?;
                }
                D3d9Response::Unit
            }
            D3d9Request::ColorFill {
                device,
                target,
                rect,
                color,
            } => {
                self.check_d3d9_operational(device)?;
                let (desc, pool, _) = self.d3d9_surface(device, target)?;
                let image = self.image(target, device)?;
                if pool != Pool::Default
                    || desc.format.is_depth()
                    || image.locked()
                    || rect.is_some_and(|rect| !desc.rect().contains(rect))
                {
                    return Err(Error::INVALID_CALL);
                }
                graphics.record(Command::Clear(Clear {
                    target: Some(image.texture(0)?),
                    depth: None,
                    rects: rect
                        .into_iter()
                        .filter(|rect| *rect != desc.rect())
                        .collect(),
                    color: Some(color),
                    depth_value: None,
                    stencil_value: None,
                }));
                D3d9Response::Unit
            }
            D3d9Request::GetRenderTargetData {
                device,
                source,
                target,
            } => {
                self.check_d3d9_operational(device)?;
                let (source_desc, source_pool, source_usage) = self.d3d9_surface(device, source)?;
                let (target_desc, target_pool, _) = self.d3d9_surface(device, target)?;
                if source_pool != Pool::Default
                    || self.image(source, device)?.texture(0)?.sample_count() > 1
                    || !source_usage.has(Usage::RENDER_TARGET)
                    || target_pool != Pool::SystemMem
                    || source_desc != target_desc
                {
                    return Err(Error::INVALID_CALL);
                }
                self.copy_d3d9_surface(graphics, device, source, None, target, None)?;
                D3d9Response::Unit
            }
            D3d9Request::GetFrontBufferData {
                device,
                swap_chain,
                target,
            } => {
                self.check_d3d9_operational(device)?;
                let source = self.swap_chain(device, swap_chain)?.front;
                let (source_desc, _, _) = self.d3d9_surface(device, source)?;
                let (target_desc, target_pool, _) = self.d3d9_surface(device, target)?;
                if target_pool != Pool::SystemMem
                    || target_desc.format != PixelFormat::Argb8888
                    || source_desc.rect() != target_desc.rect()
                {
                    return Err(Error::INVALID_CALL);
                }
                let source = self.image(source, device)?;
                let mut target = self.image(target, device)?.level(0)?.borrow_mut();
                if source.locked() || target.locked() {
                    return Err(Error::INVALID_CALL);
                }
                let texture = source.texture(0)?;
                let source = graphics
                    .pixels(&texture)
                    .ok_or(Error::Readback { texture })?;
                target.replace_system_pixels(front_buffer_pixels(
                    source_desc,
                    target_desc,
                    source,
                )?)?;
                D3d9Response::Unit
            }
            D3d9Request::SetStreamSourceFreq {
                device,
                stream,
                setting,
            } => {
                self.check_d3d9(device)?;
                let frequency = StreamFrequency::decode(stream, setting)?;
                let object = self.device_mut(device)?;
                object.state.check()?;
                if matches!(frequency, StreamFrequency::RepeatedVertices(_))
                    && !object.software_processing
                {
                    return Err(Error::NOT_AVAILABLE);
                }
                object.bindings.stream_frequency[stream as usize] = frequency;
                D3d9Response::Unit
            }
            D3d9Request::GetStreamSourceFreq { device, stream } => {
                self.check_d3d9(device)?;
                let frequency = self
                    .device(device)?
                    .bindings
                    .stream_frequency
                    .get(stream as usize)
                    .ok_or(Error::INVALID_CALL)?;
                D3d9Response::Number(frequency.raw())
            }
            D3d9Request::CheckQuerySupport { device, kind } => {
                self.check_d3d9(device)?;
                D3d9Response::Bool(self.queries.supports(kind))
            }
            D3d9Request::CreateQuery { device, kind } => {
                self.check_d3d9_operational(device)?;
                let generation = self.device(device)?.generation;
                D3d9Response::Handle(self.queries.create(device, generation, kind)?)
            }
            D3d9Request::GetQueryKind { query } => {
                D3d9Response::QueryKind(self.queries.query(query)?.kind)
            }
            D3d9Request::GetQueryDevice { query } => {
                let owner = self.queries.query(query)?.owner;
                self.add_ref(owner)?;
                D3d9Response::Handle(owner)
            }
            D3d9Request::GetQueryDataSize { query } => {
                D3d9Response::Number(self.queries.query(query)?.kind.size())
            }
            D3d9Request::IssueQuery { query, flags } => {
                let owner = self.queries.query(query)?.owner;
                let device = self.device(owner)?;
                device.state.check()?;
                let generation = device.generation;
                self.queries.issue(query, generation, flags, graphics)?;
                D3d9Response::Unit
            }
            D3d9Request::GetQueryData { query, size, flags } => {
                let owner = self.queries.query(query)?.owner;
                let device = self.device(owner)?;
                if self.queries.query(query)?.kind.size() == 8 {
                    return Ok(Response::D3d9(D3d9Response::WideQueryData(
                        self.queries.poll_value(
                            query,
                            device.generation,
                            device.state,
                            size,
                            flags,
                            graphics,
                        )?,
                    )));
                }
                let data = self.queries.poll(
                    query,
                    device.generation,
                    device.state,
                    size,
                    flags,
                    graphics,
                )?;
                D3d9Response::QueryData(data)
            }
            D3d9Request::RetainQuery { query } => {
                D3d9Response::Number(self.queries.retain(query).ok_or(Error::INVALID_CALL)?)
            }
            D3d9Request::ReleaseQuery { query } => {
                self.queries.query(query)?;
                D3d9Response::Number(self.release(query)?)
            }
        };
        Ok(Response::D3d9(response))
    }

    fn check_d3d9(&self, device: Handle) -> Result<()> {
        if self.device(device)?.version == Version::D3d8 {
            return Err(Error::NO_INTERFACE);
        }
        Ok(())
    }

    pub(super) fn active_occlusion(&self, owner: Handle) -> Vec<Occlusion> {
        self.queries.active_occlusion(owner)
    }

    fn check_d3d9_operational(&self, device: Handle) -> Result<()> {
        self.check_d3d9(device)?;
        self.device(device)?.state.check()
    }

    fn d3d9_surface(&self, device: Handle, handle: Handle) -> Result<(TextureDesc, Pool, Usage)> {
        let resource = self.resource(handle, device)?;
        match &resource.kind {
            ResourceKind::Image(image) if image.surface => {
                Ok((image.level(0)?.borrow().desc, resource.pool, resource.usage))
            }
            _ => Err(Error::INVALID_CALL),
        }
    }

    fn copy_d3d9_surface(
        &self,
        graphics: &mut Graphics,
        device: Handle,
        source: Handle,
        source_rect: Option<Rect>,
        target: Handle,
        target_rect: Option<Rect>,
    ) -> Result<()> {
        self.copy_image(
            graphics,
            device,
            CopyImage {
                source,
                target,
                source_level: 0,
                target_level: 0,
                source_rect,
                target_rect,
            },
        )
    }
}

fn front_buffer_pixels(
    source: TextureDesc,
    target: TextureDesc,
    pixels: &PixelData,
) -> Result<PixelData> {
    let mut output = PixelData::zeroed(target)?;
    if source.format == PixelFormat::Argb8888 && pixels.pitch == output.pitch {
        let size = output.bytes.len();
        output.bytes.copy_from_slice(&pixels.bytes[..size]);
        return Ok(output);
    }
    let bpp = source.format.bytes_per_pixel() as usize;
    let pixel_count = source.width as usize;
    let expand = |value: u16, maximum: u16| ((value * 255 + maximum / 2) / maximum) as u8;
    for row in 0..source.height as usize {
        let start = row * pixels.pitch as usize;
        let inputs = pixels.bytes[start..start + pixel_count * bpp].chunks_exact(bpp);
        let start = row * output.pitch as usize;
        let outputs = output.bytes[start..start + pixel_count * 4].chunks_exact_mut(4);
        for (input, output) in inputs.zip(outputs) {
            let argb = match source.format {
                PixelFormat::Argb8888 => [input[0], input[1], input[2], input[3]],
                PixelFormat::Xrgb8888 => [input[0], input[1], input[2], u8::MAX],
                PixelFormat::Rgba8888 => [input[2], input[1], input[0], input[3]],
                PixelFormat::Rgb555 | PixelFormat::Rgb565 | PixelFormat::Argb1555 => {
                    let bits = u16::from_le_bytes([input[0], input[1]]);
                    let blue = expand(bits & 31, 31);
                    let (green, red) = if source.format == PixelFormat::Rgb565 {
                        (expand((bits >> 5) & 63, 63), expand(bits >> 11, 31))
                    } else {
                        (expand((bits >> 5) & 31, 31), expand((bits >> 10) & 31, 31))
                    };
                    let alpha = if source.format == PixelFormat::Argb1555 && bits >> 15 == 0 {
                        0
                    } else {
                        u8::MAX
                    };
                    [blue, green, red, alpha]
                }
                _ => return Err(Error::NOT_AVAILABLE),
            };
            output.copy_from_slice(&argb);
        }
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stream_frequency_round_trips_native_bits() {
        let instances = STREAM_INDEXED_DATA | 124;
        assert_eq!(
            StreamFrequency::decode(0, instances).unwrap().raw(),
            instances
        );
        let per_instance = STREAM_INSTANCE_DATA | 1;
        assert_eq!(
            StreamFrequency::decode(1, per_instance).unwrap().raw(),
            per_instance
        );
        assert_eq!(
            StreamFrequency::decode(0, 1).unwrap(),
            StreamFrequency::PerVertex
        );
        assert_eq!(
            StreamFrequency::decode(7, 1).unwrap(),
            StreamFrequency::PerVertex
        );
    }

    #[test]
    fn invalid_stream_flags_do_not_alias_supported_divisors() {
        assert_eq!(StreamFrequency::decode(8, 1), Err(Error::INVALID_CALL));
        assert_eq!(StreamFrequency::decode(0, 0), Err(Error::INVALID_CALL));
        assert_eq!(
            StreamFrequency::decode(0, STREAM_FLAGS | 1),
            Err(Error::INVALID_CALL)
        );
        assert_eq!(
            StreamFrequency::decode(0, STREAM_INSTANCE_DATA | 1),
            Err(Error::INVALID_CALL)
        );
        assert_eq!(
            StreamFrequency::decode(1, STREAM_INDEXED_DATA | 1),
            Err(Error::INVALID_CALL)
        );
        assert_eq!(
            StreamFrequency::decode(1, STREAM_INSTANCE_DATA | 2),
            Ok(StreamFrequency::PerInstance(2))
        );
    }
}
