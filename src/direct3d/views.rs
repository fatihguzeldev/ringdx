use super::*;
use std::marker::PhantomData;

/// A borrowed interface view shares the controlling device, resources, and state.
pub struct DeviceView<'a, I> {
    device: &'a mut Device,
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
