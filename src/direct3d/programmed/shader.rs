use super::{
    state::{Member, Value},
    *,
};
use crate::shaders::{
    ShaderError, ShaderFault, ShaderModule, ShaderStage, ShaderVersionPolicy, VertexLayout,
};
use std::{collections::HashMap, rc::Rc};
impl From<ShaderError> for Error {
    fn from(e: ShaderError) -> Self {
        match e.fault {
            ShaderFault::Invalid => Error::INVALID_CALL,
            ShaderFault::Unsupported => Error::NOT_AVAILABLE,
        }
    }
}
#[derive(Clone, Debug)]
pub struct Shader {
    pub(super) owner: u64,
    pub(super) object: u64,
    pub(super) inner: Rc<ShaderModule>,
}
impl Shader {
    pub fn stage(&self) -> ShaderStage {
        self.inner.stage()
    }
    pub fn bytecode(&self) -> &[u8] {
        self.inner.bytecode()
    }
    pub fn id(&self) -> u64 {
        self.object
    }
}
#[derive(Clone, Debug)]
pub struct Declaration {
    pub(super) owner: u64,
    pub(super) object: u64,
    pub(super) inner: Rc<VertexLayout>,
}
impl Declaration {
    pub fn layout(&self) -> &VertexLayout {
        &self.inner
    }
    pub fn id(&self) -> u64 {
        self.object
    }
}
#[derive(Clone)]
enum Token {
    Vertex(Declaration, Option<Shader>),
    Pixel(Shader),
}
#[derive(Default)]
pub(super) struct ShaderObjects {
    tokens: HashMap<u32, Token>,
    fvfs: HashMap<u32, Declaration>,
}
impl ShaderObjects {
    pub fn reset_tokens(&mut self) {
        self.tokens.clear()
    }
}
pub(super) fn stage_slot(s: ShaderStage) -> usize {
    usize::from(s == ShaderStage::Pixel)
}
impl Device {
    pub(super) fn shader_policy(&self) -> ShaderVersionPolicy {
        match self.sdk_profile() {
            SdkProfile::D3d8 => ShaderVersionPolicy::D3d8,
            SdkProfile::D3d81 => ShaderVersionPolicy::D3d81,
            _ => ShaderVersionPolicy::D3d9,
        }
    }
    fn decode_shader(&self, stage: ShaderStage, bytes: &[u8]) -> Result<Shader> {
        self.live()?;
        let module = ShaderModule::parse(self.shader_policy(), bytes)?;
        if module.stage() != stage {
            return Err(Error::INVALID_CALL);
        }
        if stage == ShaderStage::Pixel
            && u32::from(module.version().0) > (self.factory.pixel_shader_version() >> 8) & 0xff
        {
            return Err(Error::NOT_AVAILABLE);
        }
        Ok(Shader {
            owner: self.owner,
            object: new_id()?,
            inner: Rc::new(module),
        })
    }
    pub fn create_shader(&self, stage: ShaderStage, bytes: &[u8]) -> Result<Shader> {
        if self.version == Version::D3d8 {
            return Err(Error::INVALID_CALL);
        }
        self.decode_shader(stage, bytes)
    }
    pub fn create_vertex_declaration(&self, bytes: &[u8]) -> Result<Declaration> {
        if self.version == Version::D3d8 {
            return Err(Error::INVALID_CALL);
        }
        Ok(Declaration {
            owner: self.owner,
            object: new_id()?,
            inner: Rc::new(VertexLayout::from_d3d9(bytes)?),
        })
    }
    pub fn set_shader(&mut self, stage: ShaderStage, shader: Option<&Shader>) -> Result<()> {
        if self.version == Version::D3d8
            || shader.is_some_and(|s| s.owner != self.owner || s.stage() != stage)
        {
            return Err(Error::INVALID_CALL);
        }
        self.assign(
            Member::Shader(stage_slot(stage)),
            Value::Shader(shader.cloned()),
        );
        Ok(())
    }
    pub fn shader(&self, stage: ShaderStage) -> Option<Shader> {
        self.state.shaders[stage_slot(stage)].clone()
    }
    pub fn set_vertex_declaration(&mut self, decl: Option<&Declaration>) -> Result<()> {
        if self.version == Version::D3d8 || decl.is_some_and(|d| d.owner != self.owner) {
            return Err(Error::INVALID_CALL);
        }
        self.assign(Member::Layout, Value::Layout(decl.cloned(), 0));
        Ok(())
    }
    pub fn vertex_declaration(&self) -> Option<Declaration> {
        self.state.layout.clone()
    }
    pub fn fvf(&self) -> u32 {
        self.state.fvf
    }
    fn bind_fvf(&mut self, bits: u32) -> Result<()> {
        let decl = if let Some(v) = self.objects.fvfs.get(&bits) {
            v.clone()
        } else {
            let layout = VertexLayout::from_fvf(self.shader_policy(), bits)?;
            let decl = Declaration {
                owner: self.owner,
                object: new_id()?,
                inner: Rc::new(layout),
            };
            // In-flight draws keep their own immutable declarations after eviction.
            if self.objects.fvfs.len() >= 128 {
                self.objects.fvfs.clear();
            }
            self.objects.fvfs.insert(bits, decl.clone());
            decl
        };
        self.assign(Member::Layout, Value::Layout(Some(decl), bits));
        Ok(())
    }
    pub fn set_fvf(&mut self, bits: u32) -> Result<()> {
        if self.version == Version::D3d8 {
            return Err(Error::INVALID_CALL);
        }
        self.bind_fvf(bits)
    }
    fn insert_token(&mut self, t: Token) -> Result<u32> {
        let token = super::new_token8()?;
        self.objects
            .tokens
            .try_reserve(1)
            .map_err(|_| Error::OUT_OF_MEMORY)?;
        self.objects.tokens.insert(token, t);
        Ok(token)
    }
    pub fn create_vertex_shader8(&mut self, decl: &[u8], code: Option<&[u8]>) -> Result<u32> {
        let usage = if self.software_vertex_processing() {
            Usage::SOFTWARE_PROCESSING
        } else {
            0
        };
        self.create_vertex_shader8_with_usage(decl, code, Usage(usage))
    }
    pub fn create_vertex_shader8_with_usage(
        &mut self,
        decl: &[u8],
        code: Option<&[u8]>,
        usage: Usage,
    ) -> Result<u32> {
        if self.version != Version::D3d8
            || usage.0 & !Usage::SOFTWARE_PROCESSING != 0
            || self.creation.behavior & 0x80 == 0
                && usage.contains(Usage::SOFTWARE_PROCESSING) != self.software_vertex_processing()
        {
            return Err(Error::INVALID_CALL);
        }
        let decl = Declaration {
            owner: self.owner,
            object: new_id()?,
            inner: Rc::new(VertexLayout::from_d3d8(decl)?),
        };
        let shader = code
            .map(|s| self.decode_shader(ShaderStage::Vertex, s))
            .transpose()?;
        self.insert_token(Token::Vertex(decl, shader))
    }
    pub fn create_pixel_shader8(&mut self, code: &[u8]) -> Result<u32> {
        if self.version != Version::D3d8 {
            return Err(Error::INVALID_CALL);
        }
        let shader = self.decode_shader(ShaderStage::Pixel, code)?;
        self.insert_token(Token::Pixel(shader))
    }
    pub fn set_vertex_shader8(&mut self, word: u32) -> Result<()> {
        if self.version != Version::D3d8 {
            return Err(Error::INVALID_CALL);
        }
        if word & 1 == 0 {
            self.bind_fvf(word)?;
            self.assign(Member::Shader(0), Value::Shader(None));
            return Ok(());
        }
        let Some(Token::Vertex(decl, shader)) = self.objects.tokens.get(&word).cloned() else {
            return Err(Error::INVALID_CALL);
        };
        for (reg, values) in decl.inner.initial_constants() {
            self.assign(Member::Float(0, *reg as usize), Value::Float(*values));
        }
        self.assign(Member::Layout, Value::Layout(Some(decl), 0));
        self.assign(Member::Shader(0), Value::Shader(shader));
        Ok(())
    }
    pub fn set_pixel_shader8(&mut self, token: u32) -> Result<()> {
        if self.version != Version::D3d8 {
            return Err(Error::INVALID_CALL);
        }
        let shader = if token == 0 {
            None
        } else {
            match self.objects.tokens.get(&token) {
                Some(Token::Pixel(p)) => Some(p.clone()),
                _ => return Err(Error::INVALID_CALL),
            }
        };
        self.assign(Member::Shader(1), Value::Shader(shader));
        Ok(())
    }
    pub fn delete_shader8(&mut self, stage: ShaderStage, token: u32) -> Result<()> {
        if !matches!(
            (stage, self.objects.tokens.get(&token)),
            (ShaderStage::Vertex, Some(Token::Vertex(..)))
                | (ShaderStage::Pixel, Some(Token::Pixel(_)))
        ) {
            return Err(Error::INVALID_CALL);
        }
        self.objects.tokens.remove(&token);
        Ok(())
    }
    pub fn set_float_constants(
        &mut self,
        stage: ShaderStage,
        start: usize,
        values: &[[f32; 4]],
    ) -> Result<()> {
        self.float_range(stage, start, values.len())?;
        for (i, v) in values.iter().enumerate() {
            self.assign(
                Member::Float(stage_slot(stage), start + i),
                Value::Float(*v),
            )
        }
        Ok(())
    }
    fn float_range(
        &self,
        stage: ShaderStage,
        start: usize,
        count: usize,
    ) -> Result<std::ops::Range<usize>> {
        let bound = match (self.version, stage) {
            (Version::D3d8, ShaderStage::Vertex) => 96,
            (Version::D3d8, ShaderStage::Pixel) => 8,
            (_, ShaderStage::Pixel) => 224,
            _ => 256,
        };
        let end = start
            .checked_add(count)
            .filter(|end| *end <= bound)
            .ok_or(Error::INVALID_CALL)?;
        Ok(start..end)
    }
    pub fn float_constants(
        &self,
        stage: ShaderStage,
        start: usize,
        count: usize,
    ) -> Result<&[[f32; 4]]> {
        Ok(&self.state.banks[stage_slot(stage)].float[self.float_range(stage, start, count)?])
    }
    pub fn int_constants(
        &self,
        stage: ShaderStage,
        start: usize,
        count: usize,
    ) -> Result<&[[i32; 4]]> {
        if self.version == Version::D3d8 {
            return Err(Error::INVALID_CALL);
        }
        self.state.banks[stage_slot(stage)]
            .int
            .get(start..start.checked_add(count).ok_or(Error::INVALID_CALL)?)
            .ok_or(Error::INVALID_CALL)
    }
    pub fn bool_constants(
        &self,
        stage: ShaderStage,
        start: usize,
        output: &mut [bool],
    ) -> Result<()> {
        if self.version == Version::D3d8 {
            return Err(Error::INVALID_CALL);
        }
        let vals = self.state.banks[stage_slot(stage)]
            .bool_
            .get(start..start.checked_add(output.len()).ok_or(Error::INVALID_CALL)?)
            .ok_or(Error::INVALID_CALL)?;
        for (o, v) in output.iter_mut().zip(vals) {
            *o = v[0] != 0
        }
        Ok(())
    }
    pub fn shader8(&self, stage: ShaderStage) -> Result<u32> {
        if self.version != Version::D3d8 {
            return Err(Error::INVALID_CALL);
        }
        Ok(match stage {
            ShaderStage::Vertex if self.state.fvf != 0 => self.state.fvf,
            ShaderStage::Vertex => self
                .state
                .layout
                .as_ref()
                .and_then(|l| {
                    self.objects.tokens.iter().find_map(|(token, v)| {
                        matches!(v,Token::Vertex(d,_)if d.id()==l.id()).then_some(*token)
                    })
                })
                .unwrap_or(0),
            ShaderStage::Pixel => self.state.shaders[1]
                .as_ref()
                .and_then(|p| {
                    self.objects.tokens.iter().find_map(|(token, v)| {
                        matches!(v,Token::Pixel(s)if s.id()==p.id()).then_some(*token)
                    })
                })
                .unwrap_or(0),
        })
    }
    pub fn shader_function8(&self, stage: ShaderStage, token: u32) -> Result<&[u8]> {
        match (stage, self.objects.tokens.get(&token)) {
            (ShaderStage::Vertex, Some(Token::Vertex(_, Some(s))))
            | (ShaderStage::Pixel, Some(Token::Pixel(s))) => Ok(s.bytecode()),
            (ShaderStage::Vertex, Some(Token::Vertex(_, None))) => Ok(&[]),
            _ => Err(Error::INVALID_CALL),
        }
    }
    pub fn shader_declaration8(&self, token: u32) -> Result<&[u8]> {
        match self.objects.tokens.get(&token) {
            Some(Token::Vertex(d, _)) => Ok(d.inner.bytecode()),
            _ => Err(Error::INVALID_CALL),
        }
    }
    pub fn set_int_constants(
        &mut self,
        stage: ShaderStage,
        start: usize,
        values: &[[i32; 4]],
    ) -> Result<()> {
        if self.version == Version::D3d8 || start.checked_add(values.len()).is_none_or(|n| n > 16) {
            return Err(Error::INVALID_CALL);
        }
        for (i, v) in values.iter().enumerate() {
            self.assign(Member::Int(stage_slot(stage), start + i), Value::Int(*v))
        }
        Ok(())
    }
    pub fn set_bool_constants(
        &mut self,
        stage: ShaderStage,
        start: usize,
        values: &[bool],
    ) -> Result<()> {
        if self.version == Version::D3d8 || start.checked_add(values.len()).is_none_or(|n| n > 16) {
            return Err(Error::INVALID_CALL);
        }
        for (i, v) in values.iter().enumerate() {
            self.assign(
                Member::Bool(stage_slot(stage), start + i),
                Value::U32(u32::from(*v)),
            )
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graphics::PixelFormat;

    #[test]
    fn declarations_and_recorded_constants_are_scoped_and_failed_calls_preserve_state() {
        let p = PresentationParameters::windowed(8, 8, PixelFormat::Argb8888);
        let make = || Factory::new(Version::D3d9).create_device(1, 1, p).unwrap();
        let mut a = make();
        let mut b = make();
        a.set_fvf(0x44).unwrap();
        b.set_fvf(0x44).unwrap();
        let decl = a.vertex_declaration().unwrap();
        assert_eq!(
            a.set_vertex_declaration(b.vertex_declaration().as_ref()),
            Err(Error::INVALID_CALL)
        );
        assert_eq!(a.vertex_declaration().unwrap().id(), decl.id());
        a.begin_state_block().unwrap();
        a.set_float_constants(ShaderStage::Pixel, 223, &[[4.; 4]])
            .unwrap();
        assert_eq!(
            a.set_float_constants(ShaderStage::Pixel, 223, &[[9.; 4]; 2]),
            Err(Error::INVALID_CALL)
        );
        let block = a.end_state_block().unwrap();
        assert_eq!(
            a.float_constants(ShaderStage::Pixel, 223, 1).unwrap(),
            &[[0.; 4]]
        );
        a.apply_state_block(&block).unwrap();
        assert_eq!(
            a.float_constants(ShaderStage::Pixel, 223, 1).unwrap(),
            &[[4.; 4]]
        );
        assert_eq!(
            a.float_constants(ShaderStage::Pixel, 224, 1),
            Err(Error::INVALID_CALL)
        );
    }
}
