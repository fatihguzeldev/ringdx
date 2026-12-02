#[path = "../support/software_raster.rs"]
mod software_raster_fixture;

#[wasm_bindgen]
pub fn software_raster_cases() -> js_sys::Uint32Array {
    use software_raster_fixture::{Case, coverage};
    let mut words = Vec::new();
    let mut append = |case: Case| {
        words.extend(case.vertices.into_iter().flatten().map(f32::to_bits));
        words.extend(case.viewport.map(f32::to_bits));
        words.extend(case.pixel.map(|axis| axis as u32));
        words.extend([case.samples, u32::from(case.depth_clip)]);
        words.extend([coverage(case), 0, 0, 0]);
    };
    for samples in [1, 4, 8] {
        let first = Case::half_quad(samples);
        let second = Case::other_half(samples);
        append(first);
        append(second);
        append(Case {
            vertices: [first.vertices[0]; 3],
            ..first
        });
        append(Case {
            vertices: [first.vertices[0], first.vertices[2], first.vertices[1]],
            ..first
        });
        append(Case {
            viewport: [-16384., -8192., 32768., 16384.],
            pixel: [-1, -1],
            ..first
        });
        append(Case {
            viewport: [-16384., -8192., 32768., 16384.],
            pixel: [0, 0],
            ..second
        });
        append(Case {
            vertices: [[-1., 1., -1., 1.], [1., 1., 1., 1.], [-1., -1., 1., 1.]],
            viewport: [0., 0., 2., 2.],
            ..first
        });
        append(Case {
            vertices: [[-2., 2., 0., 1.], [3., 0., 2., 2.], [-0.5, -2., 2., 1.]],
            viewport: [0., 0., 2., 2.],
            ..first
        });
        append(Case {
            vertices: [[-2., 2., 0., 1.], [3., 0., 2., 2.], [-0.5, -2., 2., 1.]],
            viewport: [0., 0., 2., 2.],
            depth_clip: false,
            ..first
        });
        append(Case {
            vertices: [[-1., 1., 0., -1.], [2., 0., 0.5, 1.], [-1., -1., 0.5, 1.]],
            viewport: [0., 0., 4., 4.],
            pixel: [1, 2],
            ..first
        });
        for dy in [-3, -1, 0, 1, 3] {
            for dx in -6..6 {
                let viewport = [dx as f32 / 256., dy as f32 / 256., 1., 1.];
                append(Case { viewport, ..first });
                append(Case { viewport, ..second });
            }
        }
    }
    js_sys::Uint32Array::from(words.as_slice())
}

#[path = "../support/software_output.rs"]
mod software_output_fixture;

#[wasm_bindgen]
pub fn software_output_cases() -> js_sys::Uint32Array {
    use ringdx::graphics::{Compare, StencilOp};
    use software_output_fixture::{Case, Operation, merge};
    let mut words = Vec::new();
    let mut append = |case: Case| {
        words.extend([
            case.depth.to_bits(),
            u32::from(case.stencil),
            case.format,
            case.count,
        ]);
        for operation in case.operations {
            words.extend([
                operation.depth.to_bits(),
                operation.mask,
                operation.comparison as u32,
                u32::from(operation.write),
            ]);
            if let Some((state, reference)) = operation.stencil {
                words.extend([
                    1,
                    state.test as u32,
                    u32::from(reference),
                    u32::from(state.read_mask),
                ]);
                words.extend([
                    u32::from(state.write_mask),
                    state.fail as u32,
                    state.depth_fail as u32,
                    state.pass as u32,
                ]);
            } else {
                words.extend([0; 8]);
            }
        }
        words.extend(merge(case));
    };
    let base = Case::overlapping();
    for format in 0..4 {
        let [first, second] = base.operations;
        append(Case { format, ..base });
        append(Case {
            format,
            operations: [second, first],
            ..base
        });
        append(Case {
            format,
            operations: [
                Operation {
                    depth: -1.,
                    mask: 255,
                    ..first
                },
                Operation {
                    depth: 0.125,
                    mask: 255,
                    ..second
                },
            ],
            ..base
        });
        let depth = 0.5f32;
        for bits in depth.to_bits() - 4..=depth.to_bits() + 4 {
            let operation = Operation {
                depth: f32::from_bits(bits),
                comparison: Compare::Equal,
                stencil: None,
                ..first
            };
            append(Case {
                format,
                depth,
                operations: [
                    operation,
                    Operation {
                        mask: 0,
                        ..operation
                    },
                ],
                ..base
            });
        }
        let (mut stencil, reference) = first.stencil.unwrap();
        for operation in [
            StencilOp::Keep,
            StencilOp::Zero,
            StencilOp::Replace,
            StencilOp::IncrementClamp,
            StencilOp::DecrementClamp,
            StencilOp::Invert,
            StencilOp::IncrementWrap,
            StencilOp::DecrementWrap,
        ] {
            stencil.pass = operation;
            stencil.depth_fail = operation;
            stencil.fail = operation;
            stencil.read_mask = 0x0f;
            stencil.write_mask = 0xf9;
            stencil.test = Compare::NotEqual;
            append(Case {
                format,
                stencil: if operation == StencilOp::IncrementWrap {
                    255
                } else {
                    reference
                },
                operations: [
                    Operation {
                        stencil: Some((stencil, reference)),
                        ..first
                    },
                    second,
                ],
                ..base
            });
        }
    }
    js_sys::Uint32Array::from(words.as_slice())
}

#[wasm_bindgen]
pub fn software_fragment_source() -> Result<String, JsValue> {
    use ringdx::shaders::{ShaderStage, dxbc::Shader};
    Shader::parse(
        &modern_shader_bytes::mrt_depth_pixel_shader(),
        ShaderStage::Pixel,
    )
    .and_then(|shader| shader.software_fragment_source())
    .map_err(js)
}

#[path = "../support/software_color.rs"]
mod software_color_fixture;

#[wasm_bindgen]
pub fn software_color_cases() -> js_sys::Uint32Array {
    use software_color_fixture::{cases, merge};
    let mut words = Vec::new();
    for case in cases() {
        words.extend(case.initial.into_iter().flatten());
        words.extend(case.widths);
        words.extend([case.format as u32, 0, 0, 0]);
        for operation in case.operations {
            words.extend(operation.colors.into_iter().flatten());
            words.extend([
                operation.mask,
                u32::from(operation.per_sample),
                operation.channels,
                u32::from(operation.blend.is_some()) | u32::from(operation.depth_test) << 1,
            ]);
            if let Some(equations) = operation.blend {
                for equation in equations {
                    words.extend([
                        equation.source as u32,
                        equation.destination as u32,
                        equation.op as u32,
                        0,
                    ]);
                }
            } else {
                words.extend([0; 8]);
            }
            words.extend(operation.constant.map(f32::to_bits));
        }
        words.extend(merge(case).into_iter().flatten());
    }
    js_sys::Uint32Array::from(words.as_slice())
}
