//! Uniform layout shared with the fixed vertex stage.

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
#[cfg_attr(target_arch = "wasm32", derive(bytemuck::Pod, bytemuck::Zeroable))]
pub struct VertexLight {
    pub diffuse: [f32; 4],
    pub ambient: [f32; 4],
    pub specular: [f32; 4],
    pub position_range: [f32; 4],
    pub direction_type: [f32; 4],
    pub attenuation: [f32; 4],
    pub cone: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
#[cfg_attr(target_arch = "wasm32", derive(bytemuck::Pod, bytemuck::Zeroable))]
pub struct VertexLighting {
    pub world: [[f32; 4]; 4],
    pub view: [[f32; 4]; 4],
    pub normal_view: [[f32; 4]; 3],
    pub normal_world: [[f32; 4]; 3],
    pub eye: [f32; 4],
    pub diffuse: [f32; 4],
    pub ambient: [f32; 4],
    pub specular: [f32; 4],
    pub emissive: [f32; 4],
    pub scene_ambient: [f32; 4],
    pub power: [f32; 4],
    pub sources: [u32; 4],
    pub flags: [u32; 4],
    pub lights: [VertexLight; 8],
}
