use crate::direct3d11::queries::*;

const CPU_LOCKABLE_MIP_CHAIN: u32 = FORMAT_MIP | FORMAT_CPU_LOCKABLE;
const ALL_TEXTURE_DIMENSIONS: u32 =
    FORMAT_TEXTURE1D | FORMAT_TEXTURE2D | FORMAT_TEXTURE3D | FORMAT_TEXTURECUBE;
const TEXTURE_SAMPLING: u32 = FORMAT_SHADER_LOAD | FORMAT_SHADER_SAMPLE | FORMAT_SHADER_GATHER;
const FILTERED_COLOR_TARGET: u32 = FORMAT_SHADER_LOAD
    | FORMAT_SHADER_SAMPLE
    | FORMAT_MIP_AUTOGEN
    | FORMAT_RENDER_TARGET
    | FORMAT_BLENDABLE
    | FORMAT_SHADER_GATHER;
const TYPED_VERTEX_BUFFER: u32 = FORMAT_BUFFER | FORMAT_IA_VERTEX_BUFFER;
const DEPTH_COMPARISON: u32 = FORMAT_SHADER_SAMPLE_COMPARISON | FORMAT_SHADER_GATHER_COMPARISON;
const FULLY_TYPED_SCANOUT: u32 = FORMAT_DISPLAY | FORMAT_BACK_BUFFER_CAST;

// Mandatory D3D11.0 roles from the FL11.0 format table. Video and the
// D3D11.2 sharing query are described by their own runtime profiles.
const SUPPORT: &[(u32, &[u32])] = &[
    (FORMAT_BUFFER | FORMAT_CPU_LOCKABLE, &[0]),
    (
        ALL_TEXTURE_DIMENSIONS | CPU_LOCKABLE_MIP_CHAIN | FORMAT_CAST_WITHIN_BIT_LAYOUT,
        &[1, 5, 9, 15, 23, 27, 33, 39, 48, 53, 60, 90, 92],
    ),
    (
        FILTERED_COLOR_TARGET
            | ALL_TEXTURE_DIMENSIONS
            | CPU_LOCKABLE_MIP_CHAIN
            | TYPED_VERTEX_BUFFER
            | FORMAT_SO_BUFFER
            | FORMAT_CAST_WITHIN_BIT_LAYOUT
            | FORMAT_TYPED_UAV,
        &[2, 16],
    ),
    (
        ALL_TEXTURE_DIMENSIONS
            | CPU_LOCKABLE_MIP_CHAIN
            | TYPED_VERTEX_BUFFER
            | FORMAT_SO_BUFFER
            | FORMAT_SHADER_LOAD
            | FORMAT_RENDER_TARGET
            | FORMAT_CAST_WITHIN_BIT_LAYOUT
            | FORMAT_TYPED_UAV,
        &[3, 4, 17, 18, 43],
    ),
    (
        ALL_TEXTURE_DIMENSIONS
            | CPU_LOCKABLE_MIP_CHAIN
            | TYPED_VERTEX_BUFFER
            | FORMAT_SO_BUFFER
            | FORMAT_SHADER_LOAD
            | FORMAT_CAST_WITHIN_BIT_LAYOUT,
        &[6, 7, 8],
    ),
    (
        FILTERED_COLOR_TARGET
            | ALL_TEXTURE_DIMENSIONS
            | CPU_LOCKABLE_MIP_CHAIN
            | TYPED_VERTEX_BUFFER
            | FORMAT_DISPLAY
            | FORMAT_CAST_WITHIN_BIT_LAYOUT
            | FORMAT_TYPED_UAV,
        &[10],
    ),
    (
        FILTERED_COLOR_TARGET
            | ALL_TEXTURE_DIMENSIONS
            | CPU_LOCKABLE_MIP_CHAIN
            | TYPED_VERTEX_BUFFER
            | FORMAT_CAST_WITHIN_BIT_LAYOUT
            | FORMAT_TYPED_UAV,
        &[11, 13, 31, 34, 35, 37, 49, 51, 54, 58, 61, 63],
    ),
    (
        ALL_TEXTURE_DIMENSIONS
            | CPU_LOCKABLE_MIP_CHAIN
            | TYPED_VERTEX_BUFFER
            | FORMAT_SHADER_LOAD
            | FORMAT_RENDER_TARGET
            | FORMAT_CAST_WITHIN_BIT_LAYOUT
            | FORMAT_TYPED_UAV,
        &[12, 14, 25, 30, 32, 36, 38, 50, 52, 59, 62, 64],
    ),
    (
        CPU_LOCKABLE_MIP_CHAIN
            | FORMAT_TEXTURE1D
            | FORMAT_TEXTURE2D
            | FORMAT_TEXTURECUBE
            | FORMAT_CAST_WITHIN_BIT_LAYOUT,
        &[19, 44],
    ),
    (
        CPU_LOCKABLE_MIP_CHAIN
            | FORMAT_TEXTURE1D
            | FORMAT_TEXTURE2D
            | FORMAT_TEXTURECUBE
            | FORMAT_DEPTH_STENCIL
            | FORMAT_CAST_WITHIN_BIT_LAYOUT,
        &[20, 40, 45, 55],
    ),
    (
        TEXTURE_SAMPLING
            | CPU_LOCKABLE_MIP_CHAIN
            | DEPTH_COMPARISON
            | FORMAT_TEXTURE1D
            | FORMAT_TEXTURE2D
            | FORMAT_TEXTURECUBE
            | FORMAT_CAST_WITHIN_BIT_LAYOUT,
        &[21, 46],
    ),
    (
        CPU_LOCKABLE_MIP_CHAIN
            | FORMAT_TEXTURE1D
            | FORMAT_TEXTURE2D
            | FORMAT_TEXTURECUBE
            | FORMAT_SHADER_LOAD
            | FORMAT_CAST_WITHIN_BIT_LAYOUT,
        &[22, 47],
    ),
    (
        FILTERED_COLOR_TARGET
            | ALL_TEXTURE_DIMENSIONS
            | CPU_LOCKABLE_MIP_CHAIN
            | TYPED_VERTEX_BUFFER
            | FULLY_TYPED_SCANOUT
            | FORMAT_CAST_WITHIN_BIT_LAYOUT
            | FORMAT_TYPED_UAV,
        &[24, 28],
    ),
    (
        FILTERED_COLOR_TARGET
            | ALL_TEXTURE_DIMENSIONS
            | CPU_LOCKABLE_MIP_CHAIN
            | TYPED_VERTEX_BUFFER
            | FORMAT_TYPED_UAV,
        &[26],
    ),
    (
        FILTERED_COLOR_TARGET
            | ALL_TEXTURE_DIMENSIONS
            | CPU_LOCKABLE_MIP_CHAIN
            | FULLY_TYPED_SCANOUT
            | FORMAT_CAST_WITHIN_BIT_LAYOUT,
        &[29, 91],
    ),
    (
        FILTERED_COLOR_TARGET
            | ALL_TEXTURE_DIMENSIONS
            | CPU_LOCKABLE_MIP_CHAIN
            | TYPED_VERTEX_BUFFER
            | DEPTH_COMPARISON
            | FORMAT_SO_BUFFER
            | FORMAT_CAST_WITHIN_BIT_LAYOUT
            | FORMAT_TYPED_UAV,
        &[41],
    ),
    (
        ALL_TEXTURE_DIMENSIONS
            | CPU_LOCKABLE_MIP_CHAIN
            | TYPED_VERTEX_BUFFER
            | FORMAT_IA_INDEX_BUFFER
            | FORMAT_SO_BUFFER
            | FORMAT_SHADER_LOAD
            | FORMAT_RENDER_TARGET
            | FORMAT_CAST_WITHIN_BIT_LAYOUT
            | FORMAT_TYPED_UAV,
        &[42],
    ),
    (
        FILTERED_COLOR_TARGET
            | ALL_TEXTURE_DIMENSIONS
            | CPU_LOCKABLE_MIP_CHAIN
            | TYPED_VERTEX_BUFFER
            | DEPTH_COMPARISON
            | FORMAT_CAST_WITHIN_BIT_LAYOUT
            | FORMAT_TYPED_UAV,
        &[56],
    ),
    (
        ALL_TEXTURE_DIMENSIONS
            | CPU_LOCKABLE_MIP_CHAIN
            | TYPED_VERTEX_BUFFER
            | FORMAT_IA_INDEX_BUFFER
            | FORMAT_SHADER_LOAD
            | FORMAT_RENDER_TARGET
            | FORMAT_CAST_WITHIN_BIT_LAYOUT
            | FORMAT_TYPED_UAV,
        &[57],
    ),
    (
        FILTERED_COLOR_TARGET | ALL_TEXTURE_DIMENSIONS | CPU_LOCKABLE_MIP_CHAIN | FORMAT_TYPED_UAV,
        &[65],
    ),
    (
        ALL_TEXTURE_DIMENSIONS | TEXTURE_SAMPLING | CPU_LOCKABLE_MIP_CHAIN,
        &[67, 68, 69, 86, 115],
    ),
    (
        CPU_LOCKABLE_MIP_CHAIN
            | FORMAT_TEXTURE2D
            | FORMAT_TEXTURE3D
            | FORMAT_TEXTURECUBE
            | FORMAT_CAST_WITHIN_BIT_LAYOUT,
        &[70, 73, 76, 79, 82, 94, 97],
    ),
    (
        TEXTURE_SAMPLING
            | CPU_LOCKABLE_MIP_CHAIN
            | FORMAT_TEXTURE2D
            | FORMAT_TEXTURE3D
            | FORMAT_TEXTURECUBE
            | FORMAT_CAST_WITHIN_BIT_LAYOUT,
        &[71, 72, 74, 75, 77, 78, 80, 81, 83, 84, 95, 96, 98, 99],
    ),
    (
        FILTERED_COLOR_TARGET | ALL_TEXTURE_DIMENSIONS | CPU_LOCKABLE_MIP_CHAIN,
        &[85],
    ),
    (
        FILTERED_COLOR_TARGET
            | ALL_TEXTURE_DIMENSIONS
            | CPU_LOCKABLE_MIP_CHAIN
            | TYPED_VERTEX_BUFFER
            | FULLY_TYPED_SCANOUT
            | FORMAT_CAST_WITHIN_BIT_LAYOUT,
        &[87],
    ),
    (
        FILTERED_COLOR_TARGET
            | ALL_TEXTURE_DIMENSIONS
            | CPU_LOCKABLE_MIP_CHAIN
            | TYPED_VERTEX_BUFFER
            | FORMAT_CAST_WITHIN_BIT_LAYOUT,
        &[88],
    ),
    (
        FULLY_TYPED_SCANOUT
            | FORMAT_TEXTURE2D
            | FORMAT_CPU_LOCKABLE
            | FORMAT_CAST_WITHIN_BIT_LAYOUT,
        &[89],
    ),
    (
        FILTERED_COLOR_TARGET
            | ALL_TEXTURE_DIMENSIONS
            | CPU_LOCKABLE_MIP_CHAIN
            | FORMAT_CAST_WITHIN_BIT_LAYOUT,
        &[93],
    ),
];

const SUPPORT2: &[(u32, &[u32])] = &[
    (
        FORMAT2_UAV_TYPED_STORE,
        &[
            2, 3, 4, 10, 11, 12, 13, 14, 16, 17, 18, 24, 25, 26, 28, 30, 31, 32, 34, 35, 36, 37,
            38, 49, 50, 51, 52, 54, 56, 57, 58, 59, 61, 62, 63, 64, 65,
        ],
    ),
    (
        FORMAT2_UAV_ATOMIC_EXCHANGE | FORMAT2_UAV_TYPED_LOAD | FORMAT2_UAV_TYPED_STORE,
        &[41],
    ),
    (
        FORMAT2_UAV_ATOMIC_ADD
            | FORMAT2_UAV_ATOMIC_BITWISE_OPS
            | FORMAT2_UAV_ATOMIC_COMPARE_STORE_OR_COMPARE_EXCHANGE
            | FORMAT2_UAV_ATOMIC_EXCHANGE
            | FORMAT2_UAV_ATOMIC_SIGNED_MIN_OR_MAX
            | FORMAT2_UAV_ATOMIC_UNSIGNED_MIN_OR_MAX
            | FORMAT2_UAV_TYPED_LOAD
            | FORMAT2_UAV_TYPED_STORE,
        &[42, 43],
    ),
];

pub(super) fn qualify(support: impl Fn(u32) -> u32, support2: impl Fn(u32) -> u32) -> bool {
    SUPPORT
        .iter()
        .all(|&(mask, formats)| formats.iter().all(|&format| support(format) & mask == mask))
        && SUPPORT2.iter().all(|&(mask, formats)| {
            formats
                .iter()
                .all(|&format| support2(format) & mask == mask)
        })
}

pub(super) fn qualify_inherited_graphics(support: impl Fn(u32) -> u32) -> bool {
    SUPPORT.iter().all(|&(mask, formats)| {
        let inherited =
            mask & !(FORMAT_TYPED_UAV | FORMAT_SHADER_GATHER | FORMAT_SHADER_GATHER_COMPARISON);
        formats
            .iter()
            .filter(|&&format| !(94..=99).contains(&format))
            .all(|&format| support(format) & inherited == inherited)
    })
}
