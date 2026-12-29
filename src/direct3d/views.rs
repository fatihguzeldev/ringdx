mod values;
use super::*;
use std::marker::PhantomData;

/// A borrowed interface view shares the controlling device, resources, and state.
pub struct DeviceView<'a, I> {
    device: &'a mut Device,
    version: Version,
    marker: PhantomData<I>,
}
pub struct Immediate1;
pub struct Immediate2;
pub struct Immediate3;
pub struct Immediate7;
impl Device {
    fn view<I>(&mut self, version: Version) -> Result<DeviceView<'_, I>> {
        self.at_least(version)?;
        if (self.version == Version::V7) != (version == Version::V7) {
            return Err(Direct3dError::NO_INTERFACE);
        }
        Ok(DeviceView {
            device: self,
            version,
            marker: PhantomData,
        })
    }
    pub fn immediate1(&mut self) -> Result<DeviceView<'_, Immediate1>> {
        self.view(Version::V1)
    }
    pub fn immediate2(&mut self) -> Result<DeviceView<'_, Immediate2>> {
        self.view(Version::V2)
    }
    pub fn immediate3(&mut self) -> Result<DeviceView<'_, Immediate3>> {
        self.view(Version::V3)
    }
    pub fn immediate7(&mut self) -> Result<DeviceView<'_, Immediate7>> {
        self.view(Version::V7)
    }
}
impl<I> DeviceView<'_, I> {
    pub fn get_direct3d(&self) -> Direct3D {
        self.device.factory_view(self.version)
    }
    pub fn identity(&self) -> u32 {
        self.device.id
    }
    pub fn begin_scene(&mut self) -> Result<()> {
        self.device.begin_scene()
    }
    pub fn end_scene(&mut self) -> Result<()> {
        self.device.end_scene()
    }
}
impl DeviceView<'_, Immediate1> {
    pub fn execute(
        &mut self,
        renderer: &mut impl Renderer,
        buffer: &mut ExecuteBuffer,
        viewport: &ViewportObject,
    ) -> Result<()> {
        self.device.execute(renderer, buffer, viewport)
    }
    pub fn execute_with_flags(
        &mut self,
        renderer: &mut impl Renderer,
        buffer: &mut ExecuteBuffer,
        viewport: &ViewportObject,
        flags: u32,
    ) -> Result<()> {
        self.device
            .execute_with_flags(renderer, buffer, viewport, flags)
    }
    pub fn pick(
        &mut self,
        buffer: &ExecuteBuffer,
        viewport: &ViewportObject,
        rect: Rect,
    ) -> Result<Vec<PickRecord>> {
        self.device.pick(buffer, viewport, rect)
    }
    pub fn swap_texture_handles(&mut self, a: u32, b: u32) -> Result<()> {
        self.device.swap_texture_handles(a, b)
    }
}
impl DeviceView<'_, Immediate2> {
    pub fn begin(&mut self, primitive: Primitive, format: VertexType) -> Result<()> {
        self.device.begin(primitive, format)
    }
    pub fn begin_indexed(
        &mut self,
        primitive: Primitive,
        format: VertexType,
        input: &[u8],
        count: usize,
    ) -> Result<()> {
        self.device.begin_indexed(primitive, format, input, count)
    }
    pub fn vertex(&mut self, bytes: &[u8]) -> Result<()> {
        self.device.vertex(bytes)
    }
    pub fn index(&mut self, index: u16) -> Result<()> {
        self.device.index(index)
    }
    pub fn end(&mut self, renderer: &mut impl Renderer) -> Result<()> {
        self.device.end(renderer)
    }
    pub fn draw_primitive(
        &mut self,
        renderer: &mut impl Renderer,
        p: Primitive,
        kind: VertexType,
        bytes: &[u8],
        count: usize,
        indices: Option<&[u16]>,
    ) -> Result<()> {
        self.device
            .draw_legacy(renderer, p, kind, bytes, count, indices)
    }
    pub fn render_target(&self) -> Surface {
        self.device.target.query_interface(directdraw::Version::V1)
    }
    pub fn swap_texture_handles(&mut self, a: u32, b: u32) -> Result<()> {
        self.device.swap_texture_handles(a, b)
    }
}
impl DeviceView<'_, Immediate3> {
    pub fn begin(&mut self, primitive: Primitive, format: u32) -> Result<()> {
        self.device.begin_fvf(primitive, format)
    }
    pub fn begin_indexed(
        &mut self,
        primitive: Primitive,
        format: u32,
        input: &[u8],
        count: usize,
    ) -> Result<()> {
        self.device
            .begin_indexed_fvf(primitive, format, input, count)
    }
    pub fn vertex(&mut self, bytes: &[u8]) -> Result<()> {
        self.device.vertex(bytes)
    }
    pub fn index(&mut self, index: u16) -> Result<()> {
        self.device.index(index)
    }
    pub fn end(&mut self, renderer: &mut impl Renderer) -> Result<()> {
        self.device.end(renderer)
    }
    pub fn draw_primitive(
        &mut self,
        renderer: &mut impl Renderer,
        p: Primitive,
        fvf: u32,
        bytes: &[u8],
        count: usize,
        indices: Option<&[u16]>,
    ) -> Result<()> {
        self.device
            .draw_primitive(renderer, p, fvf, bytes, count, indices)
    }
    pub fn render_target(&self) -> Surface {
        self.device.target.query_interface(directdraw::Version::V4)
    }
    pub fn draw_vertex_buffer(
        &mut self,
        r: &mut impl Renderer,
        primitive: Primitive,
        buffer: &VertexBuffer,
        first: usize,
        count: usize,
    ) -> Result<()> {
        self.device
            .draw_vertex_buffer(r, primitive, buffer, first, count, None)
    }
    pub fn draw_indexed_buffer(
        &mut self,
        r: &mut impl Renderer,
        p: Primitive,
        b: &VertexBuffer,
        ids: &[u16],
    ) -> Result<()> {
        self.device
            .draw_vertex_buffer(r, p, b, 0, b.descriptor().vertex_count as usize, Some(ids))
    }
}
impl DeviceView<'_, Immediate7> {
    pub fn get_info(&self, id: u32, output: &mut [u8]) -> Result<bool> {
        self.device.get_info(id, output)
    }
    pub fn render_target(&self) -> Surface {
        self.device.target.query_interface(directdraw::Version::V7)
    }
    pub fn draw_indexed_buffer(
        &mut self,
        r: &mut impl Renderer,
        p: Primitive,
        b: &VertexBuffer,
        first: usize,
        count: usize,
        ids: &[u16],
    ) -> Result<()> {
        self.device
            .draw_vertex_buffer(r, p, b, first, count, Some(ids))
    }
}
