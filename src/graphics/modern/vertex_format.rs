use super::VertexFormat;
use crate::shaders::dxbc::ComponentType;

pub(crate) fn vertex_format_for_dxgi(format: u32) -> Option<VertexFormat> {
    use VertexFormat::*;
    Some(match format {
        2 => Float4,
        3 => Uint4,
        4 => Sint4,
        6 => Float3,
        7 => Uint3,
        8 => Sint3,
        13 => Snorm16x4,
        14 => Sint16x4,
        16 => Float2,
        17 => Uint2,
        18 => Sint2,
        28 => Unorm8x4,
        30 => Uint8x4,
        37 => Snorm16x2,
        38 => Sint16x2,
        41 => Float1,
        42 => Uint1,
        43 => Sint1,
        _ => return PackedVertexFormat::from_dxgi(format).map(Packed),
    })
}

pub(crate) fn vertex_component_type(format: VertexFormat) -> ComponentType {
    match format {
        VertexFormat::Packed(format) => format.component_type(),
        VertexFormat::Float1
        | VertexFormat::Float2
        | VertexFormat::Float3
        | VertexFormat::Float4
        | VertexFormat::Unorm8x4
        | VertexFormat::Snorm16x2
        | VertexFormat::Snorm16x4 => ComponentType::Float,
        VertexFormat::Uint1
        | VertexFormat::Uint2
        | VertexFormat::Uint3
        | VertexFormat::Uint4
        | VertexFormat::Uint8x4 => ComponentType::Uint,
        VertexFormat::Sint1
        | VertexFormat::Sint2
        | VertexFormat::Sint3
        | VertexFormat::Sint4
        | VertexFormat::Sint16x2
        | VertexFormat::Sint16x4 => ComponentType::Sint,
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum PackedVertexFormat {
    Float16x4 = 10,
    Unorm16x4 = 11,
    Uint16x4 = 12,
    Unorm10x3A2 = 24,
    Uint10x3A2 = 25,
    Float11x2x10 = 26,
    Snorm8x4 = 31,
    Sint8x4 = 32,
    Float16x2 = 34,
    Unorm16x2 = 35,
    Uint16x2 = 36,
    Unorm8x2 = 49,
    Uint8x2 = 50,
    Snorm8x2 = 51,
    Sint8x2 = 52,
    Float16 = 54,
    Unorm16 = 56,
    Uint16 = 57,
    Snorm16 = 58,
    Sint16 = 59,
    Unorm8 = 61,
    Uint8 = 62,
    Snorm8 = 63,
    Sint8 = 64,
    Bgra8Unorm = 87,
    Bgrx8Unorm = 88,
}

impl PackedVertexFormat {
    pub(crate) fn from_dxgi(format: u32) -> Option<Self> {
        use PackedVertexFormat::*;
        Some(match format {
            10 => Float16x4,
            11 => Unorm16x4,
            12 => Uint16x4,
            24 => Unorm10x3A2,
            25 => Uint10x3A2,
            26 => Float11x2x10,
            31 => Snorm8x4,
            32 => Sint8x4,
            34 => Float16x2,
            35 => Unorm16x2,
            36 => Uint16x2,
            49 => Unorm8x2,
            50 => Uint8x2,
            51 => Snorm8x2,
            52 => Sint8x2,
            54 => Float16,
            56 => Unorm16,
            57 => Uint16,
            58 => Snorm16,
            59 => Sint16,
            61 => Unorm8,
            62 => Uint8,
            63 => Snorm8,
            64 => Sint8,
            87 => Bgra8Unorm,
            88 => Bgrx8Unorm,
            _ => return None,
        })
    }

    const fn widths(self) -> [u32; 4] {
        use PackedVertexFormat::*;
        match self {
            Float16x4 | Unorm16x4 | Uint16x4 => [16; 4],
            Unorm10x3A2 | Uint10x3A2 => [10, 10, 10, 2],
            Float11x2x10 => [11, 11, 10, 0],
            Snorm8x4 | Sint8x4 | Bgra8Unorm => [8; 4],
            Bgrx8Unorm => [8, 8, 8, 0],
            Float16x2 | Unorm16x2 | Uint16x2 => [16, 16, 0, 0],
            Unorm8x2 | Uint8x2 | Snorm8x2 | Sint8x2 => [8, 8, 0, 0],
            Float16 | Unorm16 | Uint16 | Snorm16 | Sint16 => [16, 0, 0, 0],
            Unorm8 | Uint8 | Snorm8 | Sint8 => [8, 0, 0, 0],
        }
    }

    pub const fn components(self) -> u32 {
        let [_, g, b, a] = self.widths();
        1 + (g != 0) as u32 + (b != 0) as u32 + (a != 0) as u32
    }

    pub const fn bytes(self) -> u32 {
        let [r, g, b, a] = self.widths();
        if matches!(self, Self::Bgrx8Unorm) {
            4
        } else {
            (r + g + b + a) / 8
        }
    }

    pub(crate) const fn component_type(self) -> ComponentType {
        use PackedVertexFormat::*;
        match self {
            Uint16x4 | Uint10x3A2 | Uint16x2 | Uint8x2 | Uint16 | Uint8 => ComponentType::Uint,
            Sint8x4 | Sint8x2 | Sint16 | Sint8 => ComponentType::Sint,
            _ => ComponentType::Float,
        }
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) const fn encoding(self) -> u32 {
        use PackedVertexFormat::*;
        let [r, g, b, a] = self.widths();
        let kind = match self {
            Uint16x4 | Uint10x3A2 | Uint16x2 | Uint8x2 | Uint16 | Uint8 => 0,
            Sint8x4 | Sint8x2 | Sint16 | Sint8 => 1,
            Snorm8x4 | Snorm8x2 | Snorm16 | Snorm8 => 3,
            Float16x4 | Float16x2 | Float16 => 4,
            Float11x2x10 => 5,
            Bgra8Unorm | Bgrx8Unorm => 6,
            _ => 2,
        };
        (1 << 31) | (kind << 20) | r | (g << 5) | (b << 10) | (a << 15)
    }
}
