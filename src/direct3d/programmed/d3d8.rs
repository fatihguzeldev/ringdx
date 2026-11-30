use std::sync::{
    Arc,
    atomic::{AtomicU32, Ordering},
};

use serde::{Deserialize, Serialize};

use crate::graphics::{Graphics, Rect};
use crate::shaders::{Api, SemanticUsage, Shader, Stage, VertexDeclaration, VertexFormat};

use super::draw::shader_error;
use super::resources::ResourceKind;
static NEXT_SHADER_TOKEN: AtomicU32 = AtomicU32::new(0x8000_0000);
use super::{CopyImage, Error, Handle, Pool, Response, Result, Session, Usage, Version};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum D3d8Request {
    CreateVertexBuffer {
        device: Handle,
        size: u32,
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
        flags: u32,
    },
    CreateVertexShader {
        device: Handle,
        #[serde(with = "serde_bytes")]
        declaration: Vec<u8>,
        #[serde(default, with = "serde_bytes")]
        function: Vec<u8>,
    },
    CreatePixelShader {
        device: Handle,
        #[serde(with = "serde_bytes")]
        function: Vec<u8>,
    },
    SetVertexShader {
        device: Handle,
        value: u32,
    },
    SetPixelShader {
        device: Handle,
        value: u32,
    },
    GetVertexShader {
        device: Handle,
    },
    GetPixelShader {
        device: Handle,
    },
    DeleteVertexShader {
        device: Handle,
        value: u32,
    },
    DeletePixelShader {
        device: Handle,
        value: u32,
    },
    VertexShaderDeclaration {
        device: Handle,
        value: u32,
    },
    VertexShaderFunction {
        device: Handle,
        value: u32,
    },
    PixelShaderFunction {
        device: Handle,
        value: u32,
    },
    SetRenderTarget {
        device: Handle,
        color: Option<Handle>,
        depth: Option<Handle>,
    },
    CopyRects {
        device: Handle,
        source: Handle,
        target: Handle,
        #[serde(default)]
        rectangles: Vec<CopyRect>,
    },
    GetInfo {
        device: Handle,
        info_id: u32,
        /// None represents a null output pointer.
        size: Option<u32>,
    },
    GetFrontBuffer {
        device: Handle,
        target: Handle,
    },
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct CopyRect {
    pub source: Rect,
    pub x: i32,
    pub y: i32,
}

impl D3d8Request {
    pub(super) fn can_suspend(&self) -> bool {
        matches!(self, Self::CopyRects { .. } | Self::GetFrontBuffer { .. })
    }
}

#[derive(Clone, Copy)]
pub(super) struct ShaderToken {
    pub(super) stage: Stage,
    pub(super) shader: Option<Handle>,
    pub(super) declaration: Option<Handle>,
}

impl ShaderToken {
    pub(super) fn references(self) -> impl Iterator<Item = Handle> {
        self.shader.into_iter().chain(self.declaration)
    }
}

impl Session {
    pub(super) fn call_d3d8(
        &mut self,
        graphics: &mut Graphics,
        request: D3d8Request,
    ) -> Result<Response> {
        use D3d8Request as Q;
        Ok(match request {
            Q::CreateVertexBuffer {
                device,
                size,
                fvf,
                pool,
                usage,
            } => {
                self.require_d3d8(device)?;
                let handle = self.create_vertex_buffer(graphics, device, size, fvf, pool, usage)?;
                Response::Handle(handle)
            }
            Q::ProcessVertices {
                device,
                source_start,
                destination_index,
                count,
                destination,
                flags,
            } => {
                self.require_d3d8(device)?;
                self.process_vertices(
                    graphics,
                    device,
                    super::process::ProcessVertices {
                        source_start,
                        destination_index,
                        count,
                        destination,
                        flags,
                        output_declaration: None,
                    },
                )?;
                Response::Unit
            }
            Q::CreateVertexShader {
                device,
                declaration,
                function,
            } => {
                self.require_d3d8(device)?;
                let declaration =
                    Arc::new(VertexDeclaration::decode_d3d8(&declaration).map_err(shader_error)?);
                let shader = if function.is_empty() {
                    if declaration.elements().iter().any(|element| {
                        element.semantic.usage == SemanticUsage::Normal
                            && element.format != VertexFormat::Float3
                    }) {
                        return Err(Error::INVALID_CALL);
                    }
                    None
                } else {
                    let shader = self.decode_d3d8(device, &function, Stage::Vertex)?;
                    shader
                        .validate_d3d8_inputs(&declaration)
                        .map_err(shader_error)?;
                    Some(shader)
                };
                Response::Number(self.create_d3d8_token(
                    device,
                    Stage::Vertex,
                    shader,
                    Some(declaration),
                )?)
            }
            Q::CreatePixelShader { device, function } => {
                self.require_d3d8(device)?;
                let shader = self.decode_d3d8(device, &function, Stage::Pixel)?;
                Response::Number(self.create_d3d8_token(
                    device,
                    Stage::Pixel,
                    Some(shader),
                    None,
                )?)
            }
            Q::SetVertexShader { device, value } => {
                self.require_d3d8(device)?;
                if value == 0 {
                    self.clear_d3d8_vertex_shader(device)?;
                } else if value < 0x8000_0000 {
                    self.set_fvf(device, value)?;
                } else {
                    let token = self.d3d8_token(device, value, Stage::Vertex)?;
                    let declaration = token.declaration.ok_or(Error::INVALID_CALL)?;
                    self.set_declaration(device, declaration)?;
                    self.set_shader(device, true, token.shader)?;
                    let constants = self.declaration(device, declaration)?.constants().to_vec();
                    let bindings = &mut self.device_mut(device)?.bindings;
                    if !constants.is_empty() {
                        let bank = Arc::make_mut(&mut bindings.vertex_constants);
                        for (index, value) in constants {
                            bank.floats[index as usize] = value;
                        }
                    }
                    bindings.d3d8_vertex_token = Some(value);
                }
                Response::Unit
            }
            Q::SetPixelShader { device, value } => {
                self.require_d3d8(device)?;
                let shader = if value == 0 {
                    None
                } else {
                    self.d3d8_token(device, value, Stage::Pixel)?.shader
                };
                self.set_shader(device, false, shader)?;
                self.device_mut(device)?.bindings.d3d8_pixel_token = (value != 0).then_some(value);
                Response::Unit
            }
            Q::GetVertexShader { device } => {
                self.require_d3d8(device)?;
                let state = self.device(device)?;
                Response::Number(
                    state
                        .bindings
                        .d3d8_vertex_token
                        .or(state.bindings.fvf)
                        .unwrap_or_default(),
                )
            }
            Q::GetPixelShader { device } => {
                self.require_d3d8(device)?;
                Response::Number(
                    self.device(device)?
                        .bindings
                        .d3d8_pixel_token
                        .unwrap_or_default(),
                )
            }
            Q::DeleteVertexShader { device, value } => {
                self.delete_d3d8_token(device, value, Stage::Vertex)?;
                Response::Unit
            }
            Q::DeletePixelShader { device, value } => {
                self.delete_d3d8_token(device, value, Stage::Pixel)?;
                Response::Unit
            }
            Q::VertexShaderDeclaration { device, value } => {
                let token = self.d3d8_token(device, value, Stage::Vertex)?;
                let handle = token.declaration.ok_or(Error::INVALID_CALL)?;
                Response::Bytes(self.declaration(device, handle)?.bytes().to_vec())
            }
            Q::VertexShaderFunction { device, value } => {
                let token = self.d3d8_token(device, value, Stage::Vertex)?;
                let bytes = token
                    .shader
                    .map(|handle| {
                        self.shader(device, handle)
                            .map(|shader| shader.bytes().to_vec())
                    })
                    .transpose()?;
                Response::Bytes(bytes.unwrap_or_default())
            }
            Q::PixelShaderFunction { device, value } => {
                let token = self.d3d8_token(device, value, Stage::Pixel)?;
                let handle = token.shader.ok_or(Error::INVALID_CALL)?;
                Response::Bytes(self.shader(device, handle)?.bytes().to_vec())
            }
            Q::SetRenderTarget {
                device,
                color,
                depth,
            } => {
                self.require_d3d8(device)?;
                let color = color
                    .or(self.device(device)?.bindings.targets[0])
                    .ok_or(Error::INVALID_CALL)?;
                let color_resource = self.resource(color, device)?;
                if !color_resource.usage.has(Usage::RENDER_TARGET)
                    || !self.image(color, device)?.surface
                {
                    return Err(Error::INVALID_CALL);
                }
                if let Some(depth) = depth {
                    let depth_resource = self.resource(depth, device)?;
                    let color_texture = self.image(color, device)?.texture(0)?;
                    let color = color_texture.desc();
                    let depth_image = self.image(depth, device)?;
                    let desc = depth_image.levels[0].borrow().desc;
                    if !depth_resource.usage.has(Usage::DEPTH_STENCIL)
                        || !depth_image.surface
                        || depth_image.texture(0)?.sample_count() != color_texture.sample_count()
                        || desc.width != color.width
                        || desc.height != color.height
                    {
                        return Err(Error::INVALID_CALL);
                    }
                }
                self.set_target(device, 0, Some(color))?;
                self.set_depth(device, depth)?;
                Response::Unit
            }
            Q::CopyRects {
                device,
                source,
                target,
                rectangles,
            } => {
                self.require_d3d8(device)?;
                let copies = if rectangles.is_empty() {
                    let desc = self.image(source, device)?.levels[0].borrow().desc;
                    vec![copy(device, source, target, desc.rect(), 0, 0)?]
                } else {
                    rectangles
                        .into_iter()
                        .map(|rect| copy(device, source, target, rect.source, rect.x, rect.y))
                        .collect::<Result<Vec<_>>>()?
                };
                self.copy_batch(graphics, device, copies)?;
                Response::Unit
            }
            Q::GetInfo {
                device,
                info_id,
                size,
            } => {
                self.require_d3d8(device)?;
                let size = size.filter(|n| *n != 0).ok_or(Error::INVALID_CALL)?;
                match info_id {
                    // No physical post-transform cache can be queried through WebGPU.
                    4 if size >= 16 => Response::DeviceInfo {
                        hresult: 1,
                        bytes: vec![0; 16],
                    },
                    4 => return Err(Error::INVALID_CALL),
                    _ => return Err(Error::Hresult(0x8000_4005)),
                }
            }
            Q::GetFrontBuffer { device, target } => {
                self.require_d3d8(device)?;
                self.copy_image(
                    graphics,
                    device,
                    CopyImage {
                        source: self.front_buffer(device)?,
                        target,
                        source_level: 0,
                        target_level: 0,
                        source_rect: None,
                        target_rect: None,
                    },
                )?;
                Response::Unit
            }
        })
    }

    fn require_d3d8(&self, device: Handle) -> Result<()> {
        if self.device(device)?.version != Version::D3d8 {
            return Err(Error::INVALID_CALL);
        }
        Ok(())
    }

    fn decode_d3d8(&self, device: Handle, bytes: &[u8], stage: Stage) -> Result<Arc<Shader>> {
        let shader = Shader::decode(Api::D3d8, bytes).map_err(shader_error)?;
        if shader.stage() != stage
            || stage == Stage::Pixel && shader.minor() > self.device(device)?.legacy_pixel_minor
        {
            return Err(Error::INVALID_CALL);
        }
        Ok(Arc::new(shader))
    }

    fn d3d8_token(&self, owner: Handle, token: u32, stage: Stage) -> Result<ShaderToken> {
        self.require_d3d8(owner)?;
        let token = self
            .device(owner)?
            .shader_tokens
            .get(&token)
            .copied()
            .ok_or(Error::INVALID_CALL)?;
        if token.stage != stage {
            return Err(Error::INVALID_CALL);
        }
        Ok(token)
    }

    fn create_d3d8_token(
        &mut self,
        owner: Handle,
        stage: Stage,
        shader: Option<Arc<Shader>>,
        declaration: Option<Arc<VertexDeclaration>>,
    ) -> Result<u32> {
        self.device(owner)?;
        let next = NEXT_SHADER_TOKEN
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |token| {
                token.checked_add(1)
            })
            .map_err(|_| Error::OUT_OF_VIDEO_MEMORY)?;
        let shader = shader
            .map(|value| self.add_shader_resource(owner, ResourceKind::Shader(value)))
            .transpose()?;
        let declaration = declaration
            .map(|value| self.add_shader_resource(owner, ResourceKind::Declaration(value)))
            .transpose()?;
        let device = self.device_mut(owner)?;
        device.shader_tokens.insert(
            next,
            ShaderToken {
                stage,
                shader,
                declaration,
            },
        );
        Ok(next)
    }

    fn add_shader_resource(&mut self, owner: Handle, kind: ResourceKind) -> Result<Handle> {
        self.add_resource(owner, Pool::Managed, Usage::default(), kind, true)
    }

    fn clear_d3d8_vertex_shader(&mut self, owner: Handle) -> Result<()> {
        self.set_shader(owner, true, None)?;
        let declaration = self.device(owner)?.bindings.declaration;
        self.replace_binding(declaration, None)?;
        let bindings = &mut self.device_mut(owner)?.bindings;
        bindings.declaration = None;
        bindings.fvf = None;
        bindings.d3d8_vertex_token = None;
        Ok(())
    }

    fn delete_d3d8_token(&mut self, owner: Handle, value: u32, stage: Stage) -> Result<()> {
        let token = self.d3d8_token(owner, value, stage)?;
        let bindings = &self.device(owner)?.bindings;
        if stage == Stage::Vertex && bindings.d3d8_vertex_token == Some(value) {
            self.clear_d3d8_vertex_shader(owner)?;
        } else if stage == Stage::Pixel && bindings.d3d8_pixel_token == Some(value) {
            self.set_shader(owner, false, None)?;
            self.device_mut(owner)?.bindings.d3d8_pixel_token = None;
        }
        self.device_mut(owner)?.shader_tokens.remove(&value);
        for reference in token.references() {
            self.release_internal(reference);
        }
        Ok(())
    }
}

fn copy(
    _owner: Handle,
    source: Handle,
    target: Handle,
    rect: Rect,
    x: i32,
    y: i32,
) -> Result<CopyImage> {
    let width = i32::try_from(rect.width()).map_err(|_| Error::INVALID_CALL)?;
    let height = i32::try_from(rect.height()).map_err(|_| Error::INVALID_CALL)?;
    let right = x.checked_add(width).ok_or(Error::INVALID_CALL)?;
    let bottom = y.checked_add(height).ok_or(Error::INVALID_CALL)?;
    Ok(CopyImage {
        source,
        target,
        source_level: 0,
        target_level: 0,
        source_rect: Some(rect),
        target_rect: Some(Rect::new(x, y, right, bottom)),
    })
}
