use ringdx::shaders::{AttributeFormat as F, ShaderVersionPolicy as P, VertexLayout};

#[test]
fn blended_fvf_keeps_color_indices_separate_from_weights_and_maps_all_texcoord_sizes() {
    let bits = 0x800e | 0x0400 | (0b11_10_01_00 << 16);
    let layout = VertexLayout::from_fvf(P::D3d9, bits).unwrap();
    let fields: Vec<_> = layout
        .attributes()
        .iter()
        .map(|f| (f.usage, f.usage_index, f.offset, f.format))
        .collect();
    assert_eq!(
        fields,
        [
            (0, 0, 0, F::Float3),
            (1, 0, 12, F::Float4),
            (2, 0, 28, F::D3dColor),
            (5, 0, 32, F::Float2),
            (5, 1, 40, F::Float3),
            (5, 2, 52, F::Float4),
            (5, 3, 68, F::Float1)
        ]
    );
    assert!(VertexLayout::from_fvf(P::D3d8, bits).is_err());
    assert!(VertexLayout::from_fvf(P::D3d81, 0x4002).is_err());
    assert_eq!(
        VertexLayout::from_fvf(P::D3d9, 0x4002).unwrap().stride(0),
        16
    );
    assert!(VertexLayout::from_fvf(P::D3d9, 0x14).is_err());
}

#[test]
fn d3d8_stream_skip_and_inline_constants_retain_original_bytes() {
    let tokens = [
        (1u32 << 29) | 2,
        (2 << 29) | (2 << 16),
        0x5002_0000,
        (2 << 29) | (4 << 16) | 5,
        (4 << 29) | (1 << 25) | 7,
        1f32.to_bits(),
        2f32.to_bits(),
        3f32.to_bits(),
        4f32.to_bits(),
        u32::MAX,
    ];
    let bytes = tokens
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect::<Vec<_>>();
    let layout = VertexLayout::from_d3d8(&bytes).unwrap();
    assert_eq!(layout.bytecode(), bytes);
    assert_eq!(layout.initial_constants(), &[(7, [1., 2., 3., 4.])]);
    assert_eq!(layout.attributes()[1].offset, 20);
    assert_eq!(layout.stride(2), 24);
    assert!(VertexLayout::from_d3d8(&bytes[..bytes.len() - 4]).is_err());
}

#[test]
fn validates_tessellator_inputs_and_reserved_declaration_semantics() {
    fn accepts(element: [u8; 8]) -> bool {
        VertexLayout::from_d3d9(
            &[
                [0, 0, 0, 0, 2, 0, 0, 0],
                element,
                [255, 0, 0, 0, 17, 0, 0, 0],
            ]
            .concat(),
        )
        .is_ok()
    }
    assert!(accepts([0, 0, 0, 0, 2, 3, 3, 0])); // normal from the declared position
    assert!(!accepts([0, 0, 4, 0, 2, 3, 3, 0]));
    assert!(!accepts([0, 0, 0, 0, 0, 0, 13, 0])); // SAMPLE requires displacement mapping
    assert!(accepts([0, 0, 12, 0, 0, 0, 8, 0])); // FLOAT1 TESSFACTOR0
    assert!(!accepts([0, 0, 12, 0, 1, 0, 8, 0]));
    assert!(!accepts([0, 0, 12, 0, 0, 0, 8, 1]));
}
