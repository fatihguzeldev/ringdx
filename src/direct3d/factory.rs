use super::*;
use crate::directdraw::DirectDraw;

/// The virtual adapter rasterizes on WebGPU and transforms vertices on the CPU.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DeviceClass {
    Hal,
    TnlHal,
    Rgb,
    Reference,
}
const CLASSES: [DeviceClass; 2] = [DeviceClass::Rgb, DeviceClass::Hal];
impl DeviceClass {
    pub(super) fn check_target(self, target: &Surface) -> Result<()> {
        let system = self == Self::Rgb;
        if target.descriptor().system_memory != system {
            return Err(if system {
                Direct3dError::INVALID_PARAMETERS
            } else {
                Direct3dError::legacy(747)
            });
        }
        if target
            .attached_depth()
            .is_some_and(|z| z.descriptor().system_memory != system)
        {
            return Err(Direct3dError::legacy(if system { 745 } else { 746 }));
        }
        Ok(())
    }
}
#[derive(Clone)]
pub struct Direct3D {
    dd: DirectDraw,
    version: Version,
}
impl Direct3D {
    pub fn version(&self) -> Version {
        self.version
    }
    pub fn from_directdraw(dd: &DirectDraw, version: Version) -> Result<Self> {
        if version == Version::V7 && !dd.supports_d3d7() {
            return Err(Direct3dError::NO_INTERFACE);
        }
        Ok(Self {
            dd: dd.clone(),
            version,
        })
    }
    pub fn enumerate_devices(&self, mut callback: impl FnMut(DeviceClass, Capabilities) -> bool) {
        for class in CLASSES {
            if !callback(class, self.version.capabilities()) {
                break;
            }
        }
    }
    pub fn find_device(&self, class: DeviceClass) -> Result<Capabilities> {
        if !CLASSES.contains(&class) {
            return Err(Direct3dError::UNSUPPORTED);
        }
        Ok(self.version.capabilities())
    }
    pub fn create_device(&self, class: DeviceClass, target: &Surface) -> Result<Device> {
        self.find_device(class)?;
        if target.creator().id() != self.dd.id() {
            return Err(Direct3dError::INVALID_PARAMETERS);
        }
        Device::create(
            self.version,
            target.clone(),
            class,
            ExecuteRuntime::DirectX7,
        )
    }
    pub fn enumerate_depth_formats(
        &self,
        class: DeviceClass,
        mut visit: impl FnMut(PixelFormat) -> bool,
    ) -> Result<()> {
        if self.version < Version::V3 {
            return Err(Direct3dError::NO_INTERFACE);
        }
        for &format in self.find_device(class)?.depth_formats {
            if !visit(format) {
                break;
            }
        }
        Ok(())
    }
    pub fn create_viewport(&self) -> Result<ViewportObject> {
        if self.version == Version::V7 {
            return Err(Direct3dError::NO_INTERFACE);
        }
        ViewportObject::with_viewport(None)
    }
    pub fn create_vertex_buffer(&self, desc: VertexBufferDesc) -> Result<VertexBuffer> {
        if self.version < Version::V3 {
            return Err(Direct3dError::NO_INTERFACE);
        }
        VertexFormat::for_version(desc.fvf, self.version)?;
        let mut vb = VertexBuffer::new(desc)?;
        vb.owner = Some(self.dd.id());
        Ok(vb)
    }
}
impl Device {
    pub fn class(&self) -> DeviceClass {
        self.class
    }
    pub fn write_device_caps(&self, output: &mut [u8]) -> Result<usize> {
        self.version.write_class_caps(self.class, output)
    }
    pub fn get_direct3d(&self) -> Direct3D {
        self.factory_view(self.version)
    }
    pub(super) fn factory_view(&self, version: Version) -> Direct3D {
        Direct3D {
            dd: self.target.creator(),
            version,
        }
    }
    pub fn enumerate_texture_formats(&self, mut visit: impl FnMut(PixelFormat) -> bool) {
        for &format in self.version.capabilities().textures {
            if !visit(format) {
                break;
            }
        }
    }
    pub fn create_execute_buffer(&self, size: usize) -> Result<ExecuteBuffer> {
        if self.version == Version::V7 {
            return Err(Direct3dError::NO_INTERFACE);
        }
        let mut b = ExecuteBuffer::new(size)?;
        b.owner = Some(self.id);
        b.runtime = self.execute_runtime;
        Ok(b)
    }
}
