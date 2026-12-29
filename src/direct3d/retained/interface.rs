use super::{Error, Result};
// IID fields in GUID display order, from d3drm.h and d3drmobj.h.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    Factory,
    Object,
    Device,
    Viewport,
    Frame,
    Visual,
    Mesh,
    MeshBuilder,
    Face,
    Light,
    Texture,
    Wrap,
    Material,
    Animation,
    AnimationSet,
    UserVisual,
    Shadow,
    ProgressiveMesh,
    ClippedVisual,
    ObjectArray,
    DeviceArray,
    ViewportArray,
    FrameArray,
    VisualArray,
    LightArray,
    PickedArray,
    FaceArray,
    AnimationArray,
    Picked2Array,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Version {
    V1,
    V2,
    V3,
}
impl Class {
    pub fn iids(self) -> &'static [u128] {
        match self {
            Self::Factory => &[
                0x2bc49361832711cfac4a0000c03825a1,
                0x4516ecc88f2011d09b6d0000c0781bc3,
                0x4516ec838f2011d09b6d0000c0781bc3,
            ],
            Self::Object => &[
                0xeb16cb00d27111ceac480000c03825a1,
                0x4516ec7c8f2011d09b6d0000c0781bc3,
            ],
            Self::Device => &[
                0xe9e192806e0511cfac4a0000c03825a1,
                0x4516ec788f2011d09b6d0000c0781bc3,
                0x549f498bbfeb11d18ed800a0c967a482,
            ],
            Self::Viewport => &[
                0xeb16cb02d27111ceac480000c03825a1,
                0x4a1b1be6bfed11d18ed800a0c967a482,
            ],
            Self::Frame => &[
                0xeb16cb03d27111ceac480000c03825a1,
                0xc3dfbd60398811d09ec20000c0291ac3,
                0xff6b7f70a40e11d191f90000f8758e66,
            ],
            Self::Visual => &[0xeb16cb04d27111ceac480000c03825a1],
            Self::Mesh => &[0xa3a80d016e1211cfac4a0000c03825a1],
            Self::MeshBuilder => &[
                0xa3a80d026e1211cfac4a0000c03825a1,
                0x4516ec778f2011d09b6d0000c0781bc3,
                0x4516ec828f2011d09b6d0000c0781bc3,
            ],
            Self::Face => &[
                0xeb16cb07d27111ceac480000c03825a1,
                0x4516ec818f2011d09b6d0000c0781bc3,
            ],
            Self::Light => &[0xeb16cb08d27111ceac480000c03825a1],
            Self::Texture => &[
                0xeb16cb09d27111ceac480000c03825a1,
                0x120f30c0162911d0941c0080c80cfa7b,
                0xff6b7f73a40e11d191f90000f8758e66,
            ],
            Self::Wrap => &[0xeb16cb0ad27111ceac480000c03825a1],
            Self::Material => &[
                0xeb16cb0bd27111ceac480000c03825a1,
                0xff6b7f75a40e11d191f90000f8758e66,
            ],
            Self::Animation => &[
                0xeb16cb0dd27111ceac480000c03825a1,
                0xff6b7f77a40e11d191f90000f8758e66,
            ],
            Self::AnimationSet => &[
                0xeb16cb0ed27111ceac480000c03825a1,
                0xff6b7f79a40e11d191f90000f8758e66,
            ],
            Self::UserVisual => &[0x59163de06d4311cfac4a0000c03825a1],
            Self::Shadow => &[
                0xaf3597806ba311cfac4a0000c03825a1,
                0x86b44e259c8211d1bb0b00a0c981a0a6,
            ],
            Self::ProgressiveMesh => &[0x4516ec798f2011d09b6d0000c0781bc3],
            Self::ClippedVisual => &[0x5434e7336d6611d1bb0b0000f875865a],
            Self::ObjectArray => &[0x242f6bc2384911d09b6d0000c0781bc3],
            Self::DeviceArray => &[0xeb16cb10d27111ceac480000c03825a1],
            Self::ViewportArray => &[0xeb16cb11d27111ceac480000c03825a1],
            Self::FrameArray => &[0xeb16cb12d27111ceac480000c03825a1],
            Self::VisualArray => &[0xeb16cb13d27111ceac480000c03825a1],
            Self::LightArray => &[0xeb16cb14d27111ceac480000c03825a1],
            Self::PickedArray => &[0xeb16cb16d27111ceac480000c03825a1],
            Self::FaceArray => &[0xeb16cb17d27111ceac480000c03825a1],
            Self::AnimationArray => &[0xd5f1cae04bd711d1b9740060083e45f3],
            Self::Picked2Array => &[0x4516ec7b8f2011d09b6d0000c0781bc3],
        }
    }
}
impl Version {
    fn from_index(i: usize) -> Self {
        [Self::V1, Self::V2, Self::V3][i]
    }
    pub(super) fn from_iid(class: Class, iid: u128) -> Result<Self> {
        if iid == 0x0000000000000000c000000000000046 {
            return Ok(Self::V1);
        }
        class
            .iids()
            .iter()
            .position(|id| *id == iid)
            .map(Self::from_index)
            .ok_or(Error::NO_INTERFACE)
    }
    pub(super) fn for_class(self, class: Class) -> Self {
        match (self, class.iids().len()) {
            (_, 1) | (Self::V2, 2) => Self::V1,
            (Self::V3, 2) => Self::V2,
            _ => self,
        }
    }
}
