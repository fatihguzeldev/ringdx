pub fn vertex_shader() -> Vec<u8> {
    vertex(false, "POSITION", false)
}

#[allow(dead_code)]
pub fn distance_vertex_shader() -> Vec<u8> {
    #[rustfmt::skip]
    let code = [
        0x0300_005f, 0x0010_10f2, 0,
        0x0300_005f, 0x0010_10f2, 1,
        0x0400_0067, 0x0010_20f2, 0, 1, // dcl_output_siv o0.xyzw, position
        0x0400_0067, 0x0010_2032, 1, 2, // dcl_output_siv o1.xy, clipDistance
        0x0400_0067, 0x0010_20c2, 1, 3, // dcl_output_siv o1.zw, cullDistance
        0x0500_0036, 0x0010_20f2, 0, 0x0010_1e46, 0,
        0x0500_0036, 0x0010_20f2, 1, 0x0010_1e46, 1,
        0x0100_003e,
    ];
    shader(
        0x0001_0050,
        &[("POSITION", 0, 0), ("DISTANCE", 0, 1)],
        &[
            ("SV_Position", 1, 0),
            ("SV_ClipDistance", 2, 1),
            ("SV_CullDistance", 3, 1),
        ],
        &code,
    )
}

#[allow(dead_code)]
pub fn distance_pixel_shader(interpolation: u32) -> Vec<u8> {
    #[rustfmt::skip]
    let code = [
        0x0400_0064 | (interpolation << 11), 0x0010_1032, 1, 2, // dcl_input_ps_siv linear v1.xy, clipDistance
        0x0400_0864, 0x0010_10c2, 1, 3, // dcl_input_ps_siv constant v1.zw, cullDistance
        0x0300_0065, 0x0010_20f2, 0,
        0x0500_0036, 0x0010_20f2, 0, 0x0010_1e46, 1,
        0x0100_003e,
    ];
    shader(
        0x50,
        &[("SV_ClipDistance", 2, 1), ("SV_CullDistance", 3, 1)],
        &[("SV_Target", 64, 0)],
        &code,
    )
}

#[allow(dead_code)]
pub fn distance_geometry_shader() -> Vec<u8> {
    #[rustfmt::skip]
    let mut code = vec![
        0x0100_185d, // dcl_input_primitive triangle
        0x0100_285c, // dcl_output_topology trianglestrip
        0x0200_005e, 3,
        0x0500_0061, 0x0020_10f2, 3, 0, 1,
        0x0500_0061, 0x0020_1032, 3, 1, 2,
        0x0500_0061, 0x0020_10c2, 3, 1, 3,
        0x0400_0067, 0x0010_20f2, 0, 1,
        0x0400_0067, 0x0010_2032, 1, 2,
        0x0400_0067, 0x0010_20c2, 1, 3,
    ];
    for row in 0..3 {
        code.extend([
            0x0600_0036,
            0x0010_20f2,
            0,
            0x0020_1e46,
            row,
            0,
            0x0600_0036,
            0x0010_20f2,
            1,
            0x0020_1e46,
            row,
            1,
            0x0100_0013, // emit
        ]);
    }
    code.push(0x0100_003e);
    let signature = [
        ("SV_Position", 1, 0),
        ("SV_ClipDistance", 2, 1),
        ("SV_CullDistance", 3, 1),
    ];
    shader(0x0002_0050, &signature, &signature, &code)
}

#[allow(dead_code)]
pub fn texture_coordinate_vertex_shader() -> Vec<u8> {
    #[rustfmt::skip]
    let instructions = [
        0x0300_005f, 0x0010_10f2, 0, // dcl_input v0 POSITION
        0x0300_005f, 0x0010_10f2, 1, // dcl_input v1 TEXCOORD
        0x0300_0065, 0x0010_20f2, 0, // dcl_output o0 A
        0x0400_0067, 0x0010_20f2, 1, 1, // dcl_output_siv o1, position
        0x0500_0036, 0x0010_20f2, 0, 0x0010_1e46, 1, // mov o0, v1
        0x0500_0036, 0x0010_20f2, 1, 0x0010_1e46, 0, // mov o1, v0
        0x0100_003e,
    ];
    shader(
        0x0001_0040,
        &[("POSITION", 0, 0), ("TEXCOORD", 0, 1)],
        &[("A", 0, 0), ("SV_Position", 1, 1)],
        &instructions,
    )
}

#[allow(dead_code)]
pub fn geometry_point_to_triangle_shader() -> Vec<u8> {
    #[rustfmt::skip]
    let instructions = [
        0x0100_085d, // dcl_input_primitive point
        0x0100_285c, // dcl_output_topology trianglestrip
        0x0200_005e, 3, // dcl_maxOutputVertexCount 3
        0x0500_0061, 0x0020_10f2, 1, 0, 1, // dcl_input_siv v[1][0], position
        0x0400_005f, 0x0020_10f2, 1, 1, // dcl_input v[1][1]
        0x0400_0067, 0x0010_20f2, 0, 1, // dcl_output_siv o0, position
        0x0300_0065, 0x0010_20f2, 1, // dcl_output o1
        0x0600_0036, 0x0010_20f2, 1, 0x0020_1e46, 0, 1, // mov o1, v[0][1]
        0x0b00_0000, 0x0010_20f2, 0, 0x0020_1e46, 0, 0, 0x0000_4002, 0xbf00_0000, 0xbf00_0000, 0, 0,
        0x0100_0013, // emit
        0x0600_0036, 0x0010_20f2, 1, 0x0020_1e46, 0, 1, // mov o1, v[0][1]
        0x0b00_0000, 0x0010_20f2, 0, 0x0020_1e46, 0, 0, 0x0000_4002, 0x3f00_0000, 0xbf00_0000, 0, 0,
        0x0100_0013, // emit
        0x0600_0036, 0x0010_20f2, 1, 0x0020_1e46, 0, 1, // mov o1, v[0][1]
        0x0b00_0000, 0x0010_20f2, 0, 0x0020_1e46, 0, 0, 0x0000_4002, 0, 0x3f00_0000, 0, 0,
        0x0100_0014, // emitThenCut
        0x0100_003e,
    ];
    shader(
        0x0002_0040,
        &[("SV_Position", 1, 0), ("COLOR", 0, 1)],
        &[("SV_Position", 1, 0), ("COLOR", 0, 1)],
        &instructions,
    )
}

#[allow(dead_code)]
pub fn geometry_viewport_index_shader() -> Vec<u8> {
    geometry_routing_shader(5, "SV_ViewportArrayIndex")
}

#[allow(dead_code)]
pub fn geometry_render_target_index_shader() -> Vec<u8> {
    geometry_routing_shader(4, "SV_RenderTargetArrayIndex")
}

fn geometry_routing_shader(system: u32, semantic: &str) -> Vec<u8> {
    #[rustfmt::skip]
    let mut instructions = vec![
        0x0100_085d, // point input
        0x0100_285c, // triangle strip output
        0x0200_005e, 3,
        0x0500_0061, 0x0020_10f2, 1, 0, 1, // SV_Position for point 0
        0x0400_005f, 0x0020_10f2, 1, 1, // COLOR for point 0
        0x0400_0067, 0x0010_20f2, 0, 1,
        0x0300_0065, 0x0010_20f2, 1,
        0x0400_0067, 0x0010_2012, 2, system, // view or target index o2.x
    ];
    for [x, y] in [[-1.0f32, 1.0], [3.0, 1.0], [-1.0, -3.0]] {
        #[rustfmt::skip]
        instructions.extend([
            0x0600_0036, 0x0010_20f2, 1, 0x0020_1e46, 0, 1,
            0x0500_0036, 0x0010_2082, 1, 0x4001, 0x3f80_0000,
            0x0600_001c, 0x0010_2012, 2, 0x0020_1ff6, 0, 1, // ftou o2.x, v[0][1].wwww
            0x0800_0036, 0x0010_20f2, 0, 0x4002, x.to_bits(), y.to_bits(), 0x3f00_0000, 0x3f80_0000,
            0x0100_0013,
        ]);
    }
    instructions.push(0x0100_003e);
    shader(
        0x0002_0050,
        &[("SV_Position", 1, 0), ("COLOR", 0, 1)],
        &[
            ("SV_Position", 1, 0),
            ("COLOR", 0, 1),
            (semantic, system, 2),
        ],
        &instructions,
    )
}

#[allow(dead_code)]
pub fn terminal_vertex_id_geometry_input(terminal: u32) -> Vec<u8> {
    #[rustfmt::skip]
    let instructions = [
        0x0400_0060, 0x0010_1012, 0, 6, // dcl_input_sgv v0.x, vertex_id
        0x0400_0067, 0x0010_20f2, 0, 1, // dcl_output_siv o0, position
        0x0300_0065, 0x0010_20f2, 1, // dcl_output o1
        0x0200_0068, 1, // dcl_temps 1
        0x0700_0020, 0x0010_0012, 0, 0x0010_100a, 0, 0x4001, terminal,
        0x0800_0036, 0x0010_20f2, 0, 0x4002, 0, 0, 0x3f00_0000, 0x3f80_0000,
        0x0900_0037, 0x0010_2012, 0, 0x0010_000a, 0, 0x4001, 0, 0x4001, 0x4080_0000,
        0x0800_0036, 0x0010_20f2, 1, 0x4002, 0, 0x3f80_0000, 0, 0x3f80_0000,
        0x0100_003e,
    ];
    let mut bytes = shader(
        0x0001_0050,
        &[("SV_VertexID", 6, 0)],
        &[("SV_Position", 1, 0), ("COLOR", 0, 1)],
        &instructions,
    );
    let input = u32::from_le_bytes(bytes[32..36].try_into().unwrap()) as usize;
    bytes[input + 36..input + 40].copy_from_slice(&0x101u32.to_le_bytes());
    bytes
}

#[allow(dead_code)]
pub fn draw_auto_stream_shaders(last: u32) -> [Vec<u8>; 2] {
    #[rustfmt::skip]
    let vertex = [
        0x0400_0060, 0x0010_1012, 0, 6, // dcl_input_sgv v0.x, vertex_id
        0x0400_0067, 0x0010_20f2, 0, 1, // dcl_output_siv o0, position
        0x0300_0065, 0x0010_20f2, 1, // dcl_output o1, COLOR
        0x0200_0068, 2, // dcl_temps 2
        0x0800_0036, 0x0010_20f2, 0, 0x4002, 0, 0, 0x3f00_0000, 0x3f80_0000,
        0x0800_0036, 0x0010_20f2, 1, 0x4002, 0, 0, 0, 0x3f80_0000,
        0x0700_0020, 0x0010_0012, 0, 0x0010_100a, 0, 0x4001, 1, // first odd vertex
        0x0900_0037, 0x0010_0012, 1, 0x0010_000a, 0, 0x4001, (-0.625f32).to_bits(), 0x4001, 4.0f32.to_bits(),
        0x0700_0020, 0x0010_0012, 0, 0x0010_100a, 0, 0x4001, last, // last odd vertex
        0x0900_0037, 0x0010_2012, 0, 0x0010_000a, 0, 0x4001, 0.625f32.to_bits(), 0x0010_000a, 1,
        0x0700_0001, 0x0010_0012, 0, 0x0010_100a, 0, 0x4001, 1, // r0.x = vertex_id & 1
        0x0900_0037, 0x0010_2012, 1, 0x0010_000a, 0, 0x4001, 1.0f32.to_bits(), 0x4001, 0,
        0x0100_003e,
    ];
    #[rustfmt::skip]
    let geometry = [
        0x0100_085d, // dcl_input_primitive point
        0x0100_085c, // dcl_output_topology pointlist
        0x0200_005e, 1, // dcl_maxOutputVertexCount 1
        0x0500_0061, 0x0020_10f2, 1, 0, 1, // dcl_input_siv v[1][0], position
        0x0400_005f, 0x0020_10f2, 1, 1, // dcl_input v[1][1], COLOR
        0x0400_0067, 0x0010_20f2, 0, 1, // dcl_output_siv o0, position
        0x0300_0065, 0x0010_20f2, 1, // dcl_output o1, COLOR
        0x0404_001f, 0x0020_100a, 0, 1, // if_nz v[0][1].x
        0x0600_0036, 0x0010_20f2, 0, 0x0020_1e46, 0, 0,
        0x0600_0036, 0x0010_20f2, 1, 0x0020_1e46, 0, 1,
        0x0100_0013, // emit
        0x0100_0015, // endif
        0x0100_003e,
    ];
    let io = [("SV_Position", 1, 0), ("COLOR", 0, 1)];
    let mut source = shader(0x0001_0040, &[("SV_VertexID", 6, 0)], &io, &vertex);
    let input = u32::from_le_bytes(source[32..36].try_into().unwrap()) as usize;
    source[input + 36..input + 40].copy_from_slice(&0x101u32.to_le_bytes());
    [source, shader(0x0002_0040, &io, &io, &geometry)]
}

#[allow(dead_code)]
pub fn terminal_vertex_id_patch_input(terminal: u32) -> Vec<u8> {
    #[rustfmt::skip]
    let mut instructions = vec![
        0x0400_0060, 0x0010_1012, 0, 6, // dcl_input_sgv v0.x, vertex_id
        0x0400_0067, 0x0010_20f2, 0, 1, // dcl_output_siv o0, position
        0x0300_0065, 0x0010_20f2, 1, // dcl_output o1
        0x0200_0068, 2,
        0x0800_0036, 0x0010_00f2, 1, 0x4002, 0x4080_0000, 0, 0x3f00_0000, 0x3f80_0000,
    ];
    for (corner, [x, y]) in [[-0.5f32, -0.5], [0.5, -0.5], [-0.5, 0.5]]
        .into_iter()
        .enumerate()
    {
        #[rustfmt::skip]
        instructions.extend([
            0x0700_0020, 0x0010_0012, 0, 0x0010_100a, 0, 0x4001, 3 * terminal + corner as u32,
            0x0c00_0037, 0x0010_0032, 1, 0x0010_000a, 0,
            0x4002, x.to_bits(), y.to_bits(), 0, 0, 0x0010_0e46, 1,
        ]);
    }
    #[rustfmt::skip]
    instructions.extend([
        0x0500_0036, 0x0010_20f2, 0, 0x0010_0e46, 1,
        0x0800_0036, 0x0010_20f2, 1, 0x4002, 0, 0x3f80_0000, 0, 0x3f80_0000,
        0x0100_003e,
    ]);
    let mut bytes = shader(
        0x0001_0050,
        &[("SV_VertexID", 6, 0)],
        &[("SV_Position", 1, 0), ("COLOR", 0, 1)],
        &instructions,
    );
    let input = u32::from_le_bytes(bytes[32..36].try_into().unwrap()) as usize;
    bytes[input + 36..input + 40].copy_from_slice(&0x101u32.to_le_bytes());
    bytes
}

#[allow(dead_code)]
pub fn geometry_point_to_quad_shader(max_vertices: u32) -> Vec<u8> {
    #[rustfmt::skip]
    let mut instructions = vec![
        0x0100_085d, // dcl_input_primitive point
        0x0100_285c, // dcl_output_topology trianglestrip
        0x0200_005e, max_vertices, // dcl_maxOutputVertexCount
        0x0500_0061, 0x0020_10f2, 1, 0, 1, // dcl_input_siv v[1][0], position
        0x0400_005f, 0x0020_10f2, 1, 1, // dcl_input v[1][1]
        0x0400_0067, 0x0010_20f2, 0, 1, // dcl_output_siv o0, position
        0x0300_0065, 0x0010_20f2, 1, // dcl_output o1
    ];
    for (corner, [x, y]) in [[-0.5f32, -0.5], [0.5, -0.5], [-0.5, 0.5], [0.5, 0.5]]
        .into_iter()
        .enumerate()
    {
        if corner < 2 {
            instructions.extend([0x0600_0036, 0x0010_20f2, 1, 0x0020_1e46, 0, 1]); // mov o1, v[0][1]
        } else {
            instructions.extend([
                0x0800_0036,
                0x0010_20f2,
                1,
                0x0000_4002,
                0,
                0,
                0x3f80_0000,
                0x3f80_0000,
            ]); // mov o1, l(0,0,1,1)
        }
        instructions.extend([
            0x0b00_0000,
            0x0010_20f2,
            0,
            0x0020_1e46,
            0,
            0,
            0x0000_4002,
            x.to_bits(),
            y.to_bits(),
            0,
            0,
        ]);
        instructions.push(0x0100_0013); // emit
    }
    instructions.push(0x0100_003e);
    shader(
        0x0002_0040,
        &[("SV_Position", 1, 0), ("COLOR", 0, 1)],
        &[("SV_Position", 1, 0), ("COLOR", 0, 1)],
        &instructions,
    )
}

#[allow(dead_code)]
pub fn geometry_multi_stream_shader() -> Vec<u8> {
    geometry_multi_stream_shader_with_input(false)
}

pub fn geometry_multi_stream_shader_with_input(triangle: bool) -> Vec<u8> {
    let names = ["VALUE0", "COLOR", "VALUE2", "VALUE3"];
    let mut outputs = words(&[8, 8]);
    outputs.resize(8 + 8 * 28, 0);
    let mut instructions = vec![
        if triangle { 0x0100_185d } else { 0x0100_085d }, // dcl_input_primitive
        0x0200_005e,
        7, // dcl_maxOutputVertexCount
    ];
    for (stream, name) in names.into_iter().enumerate() {
        for (register, (semantic, system)) in
            [("SV_Position", 1), (name, 0)].into_iter().enumerate()
        {
            let entry = 8 + (stream * 2 + register) * 28;
            let name_offset = outputs.len() as u32;
            outputs[entry..entry + 28].copy_from_slice(&words(&[
                stream as u32,
                name_offset,
                0,
                system,
                3,
                register as u32,
                15,
            ]));
            outputs.extend_from_slice(semantic.as_bytes());
            outputs.push(0);
        }
        #[rustfmt::skip]
        instructions.extend([
            0x0300_008f, 0x0011_0000, stream as u32, // dcl_stream m#
            0x0100_085c, // dcl_output_topology pointlist
            0x0400_0067, 0x0010_20f2, 0, 1, // dcl_output_siv o0, position
            0x0300_0065, 0x0010_20f2, 1, // dcl_output o1.xyzw
        ]);
    }
    outputs.resize(outputs.len().next_multiple_of(4), 0);
    for (index, stream) in [3u32, 0, 1, 3, 2, 0, 3].into_iter().enumerate() {
        let [x, y] = [
            [-0.625f32, 0.625],
            [0.625, 0.625],
            [-0.625, -0.625],
            [0.625, -0.625],
        ][stream as usize];
        let color = [
            u32::from(stream == 0),
            u32::from(stream == 1),
            u32::from(stream >= 2),
        ]
        .map(|v| (v as f32).to_bits());
        #[rustfmt::skip]
        instructions.extend([
            0x0800_0036, 0x0010_20f2, 0, 0x0000_4002, x.to_bits(), y.to_bits(), 0x3f00_0000, 0x3f80_0000,
            0x0800_0036, 0x0010_20f2, 1, 0x0000_4002, color[0], color[1], color[2], (10. + index as f32).to_bits(),
            0x0300_0075, 0x0011_0000, stream, // emit_stream m#
        ]);
    }
    instructions.push(0x0100_003e);
    let mut program = vec![0x0002_0050, 2 + instructions.len() as u32];
    program.extend_from_slice(&instructions);
    dxbc_parts(vec![
        (b"ISGN", signature(&[], true)),
        (b"OSG5", outputs),
        (b"SHEX", words(&program)),
    ])
}

#[allow(dead_code)]
pub fn wide_multistream_geometry_shader(registers: u32) -> Vec<u8> {
    let mut outputs = words(&[2 * registers, 8]);
    outputs.resize(8 + (2 * registers) as usize * 28, 0);
    let name = outputs.len() as u32;
    outputs.extend_from_slice(b"VALUE\0");
    outputs.resize(outputs.len().next_multiple_of(4), 0);
    let mut code = vec![0x0100_085d, 0x0200_005e, 2]; // point input, max 2 vertices
    for stream in 0..2 {
        code.extend([0x0300_008f, 0x0011_0000, stream, 0x0100_085c]); // point output
        for register in 0..registers {
            let entry = 8 + (stream * registers + register) as usize * 28;
            outputs[entry..entry + 28]
                .copy_from_slice(&words(&[stream, name, register, 0, 1, register, 15]));
            code.extend([0x0300_0065, 0x0010_20f2, register]);
        }
    }
    for stream in 0..2 {
        for register in 0..registers {
            let first = stream * 1000 + register * 4 + 1;
            code.extend([
                0x0800_0036,
                0x0010_20f2,
                register,
                0x0000_4002,
                first,
                first + 1,
                first + 2,
                first + 3,
            ]);
        }
        code.extend([0x0300_0075, 0x0011_0000, stream]);
    }
    code.push(0x0100_003e);
    let mut program = vec![0x0002_0050, 2 + code.len() as u32];
    program.extend_from_slice(&code);
    dxbc_parts(vec![
        (b"ISGN", signature(&[], true)),
        (b"OSG5", outputs),
        (b"SHEX", words(&program)),
    ])
}

#[allow(dead_code)]
pub fn geometry_adjacency_shader(triangle: bool) -> Vec<u8> {
    let rows = if triangle { 6 } else { 4 };
    let topology = if triangle { 7 } else { 6 };
    #[rustfmt::skip]
    let mut program = vec![
        0x0100_005d | (topology << 11), // dcl_input_primitive lineadj or triangleadj
        0x0100_085c, // dcl_output_topology pointlist
        0x0200_005e, rows, // dcl_maxOutputVertexCount
        0x0400_005f, 0x0020_10f2, rows, 1, // dcl_input v[rows][1]
        0x0300_0065, 0x0010_20f2, 0, // dcl_output o0.xyzw
    ];
    for row in 0..rows {
        program.extend([
            0x0600_0036,
            0x0010_20f2,
            0,
            0x0020_1e46,
            row,
            1,
            0x0100_0013,
        ]);
    }
    program.push(0x0100_003e);
    shader(
        0x0002_0040,
        &[("COLOR", 0, 1)],
        &[("VALUE", 0, 0)],
        &program,
    )
}

#[allow(dead_code)]
pub fn geometry_system_ids_shader() -> Vec<u8> {
    geometry_system_ids_for_input(1)
}

#[allow(dead_code)]
pub fn geometry_line_system_ids_shader() -> Vec<u8> {
    geometry_system_ids_for_input(2)
}

#[allow(dead_code)]
pub fn geometry_triangle_adjacency_system_ids_shader() -> Vec<u8> {
    geometry_system_ids_for_input(7)
}

fn geometry_system_ids_for_input(primitive: u32) -> Vec<u8> {
    #[rustfmt::skip]
    let instructions = [
        0x0100_005d | primitive << 11, // dcl_input_primitive
        0x0100_085c, // dcl_output_topology pointlist
        0x0200_005e, 1, // dcl_maxOutputVertexCount 1
        0x0200_00ce, 2, // dcl_gs_instance_count 2
        0x0200_005f, 0x0000_b001, // dcl_input vPrim
        0x0200_005f, 0x0002_5001, // dcl_input vGSInstanceID
        0x0300_0065, 0x0010_20f2, 0, // dcl_output o0
        0x0400_0036, 0x0010_2012, 0, 0x0000_b001, // mov o0.x, vPrim
        0x0400_0036, 0x0010_2022, 0, 0x0002_5001, // mov o0.y, vGSInstanceID
        0x0500_0036, 0x0010_20c2, 0, 0x0000_4001, 0, // mov o0.zw, l(0)
        0x0100_0013, // emit
        0x0100_003e,
    ];
    shader(0x0002_0050, &[], &[("VALUE", 0, 0)], &instructions)
}

#[allow(dead_code)]
pub fn geometry_input_corner_shader(primitive: u32, width: u32, corner: u32) -> Vec<u8> {
    #[rustfmt::skip]
    let instructions = [
        0x0100_005d | primitive << 11,
        0x0100_085c, // dcl_output_topology pointlist
        0x0200_005e, 1,
        0x0500_0061, 0x0020_10f2, width, 0, 1,
        0x0400_0067, 0x0010_20f2, 0, 1,
        0x0600_0036, 0x0010_20f2, 0, 0x0020_1e46, corner, 0,
        0x0100_0013,
        0x0100_003e,
    ];
    shader(
        0x0002_0050,
        &[("SV_Position", 1, 0)],
        &[("SV_Position", 1, 0)],
        &instructions,
    )
}

#[allow(dead_code)]
pub fn geometry_select_line_vertex_shader(index: u32) -> Vec<u8> {
    #[rustfmt::skip]
    let instructions = [
        0x0100_105d, // dcl_input_primitive line
        0x0100_085c, // dcl_output_topology pointlist
        0x0200_005e, 1, // dcl_maxOutputVertexCount 1
        0x0500_0061, 0x0020_10f2, 2, 0, 1, // dcl_input_siv v[2][0], position
        0x0400_0067, 0x0010_20f2, 0, 1, // dcl_output_siv o0, position
        0x0200_0068, 1, // dcl_temps 1
        0x0500_0036, 0x0010_0012, 0, 0x0000_4001, index, // mov r0.x, l(index)
        0x0800_0036, 0x0010_20f2, 0, 0x00e0_1e46, 1, 0x0010_000a, 0, 0, // mov o0, v[1+r0.x][0]
        0x0100_0013, // emit
        0x0100_003e,
    ];
    shader(
        0x0002_0040,
        &[("SV_Position", 1, 0)],
        &[("SV_Position", 1, 0)],
        &instructions,
    )
}

#[allow(dead_code)]
pub fn geometry_select_line_attribute_shader() -> Vec<u8> {
    #[rustfmt::skip]
    let instructions = [
        0x0100_105d, // dcl_input_primitive line
        0x0100_085c, // dcl_output_topology pointlist
        0x0200_005e, 1, // dcl_maxOutputVertexCount 1
        0x0400_005f, 0x0020_10f2, 2, 0, // dcl_input v[2][0]
        0x0400_005f, 0x0020_10f2, 2, 1, // dcl_input v[2][1]
        0x0500_005b, 0x0020_10f2, 0, 0, 2, // dcl_index_range v[0][0], 2
        0x0400_0067, 0x0010_20f2, 0, 1, // dcl_output_siv o0, position
        0x0200_0068, 1, // dcl_temps 1
        0x0500_0036, 0x0010_0032, 0, 0x0000_4001, 0, // mov r0.xy, l(0)
        // mov o0, v[1+r0.x][1+r0.y]
        0x0a00_0036, 0x0010_20f2, 0, 0x06e0_1e46, 1, 0x0010_000a, 0, 1, 0x0010_001a, 0,
        0x0100_0013, // emit
        0x0100_003e,
    ];
    shader(
        0x0002_0050,
        &[("A", 0, 0), ("B", 0, 1)],
        &[("SV_Position", 1, 0)],
        &instructions,
    )
}

#[allow(dead_code)]
pub fn compute_fill_shader() -> Vec<u8> {
    compute_fill_shader_from(7)
}

#[allow(dead_code)]
pub fn compute_fill_shader_from(origin: u32) -> Vec<u8> {
    #[rustfmt::skip]
    let instructions = [
        0x0400_009e, 0x0011_e000, 0, 4, // dcl_uav_structured u0, stride 4
        0x0200_005f, 0x0002_0012, // dcl_input vThreadID.x
        0x0200_0068, 1, // dcl_temps 1
        0x0400_009b, 4, 1, 1, // dcl_thread_group 4, 1, 1
        0x0600_001e, 0x0010_0012, 0, 0x0002_000a, 0x0000_4001, origin, // iadd r0.x, vThreadID.x, l(origin)
        0x0800_00a8, 0x0011_e012, 0, 0x0002_000a, 0x0000_4001, 0, 0x0010_000a, 0,
        0x0100_003e, // ret
    ];
    shader(0x0005_0050, &[], &[], &instructions)
}

#[allow(dead_code)]
pub fn compute_store_raw_word(value: u32) -> Vec<u8> {
    #[rustfmt::skip]
    let instructions = [
        0x0300_009d, 0x0011_e000, 0, // dcl_uav_raw u0
        0x0400_009b, 1, 1, 1, // dcl_thread_group
        0x0700_00a6, 0x0011_e012, 0, 0x0000_4001, 0, 0x0000_4001, value,
        0x0100_003e, // ret
    ];
    shader(0x0005_0050, &[], &[], &instructions)
}

#[allow(dead_code)]
pub fn tiled_uav_alias_shader(pixel: bool) -> Vec<u8> {
    let slot = u32::from(pixel);
    let first = if pixel { 13 } else { 7 };
    let second = if pixel { 89 } else { 99 };
    #[rustfmt::skip]
    let mut instructions = vec![
        0x0300_009d, 0x0011_e000, slot,
        0x0300_009d, 0x0011_e000, slot + 1,
        0x0300_009d, 0x0011_e000, slot + 2,
        0x0200_0068, 1, // dcl_temps 1
    ];
    if !pixel {
        instructions.extend([0x0400_009b, 1, 1, 1]);
    }
    #[rustfmt::skip]
    instructions.extend([
        // Write while addressing the first virtual tile, and atomically add through its alias.
        0x0700_00a6, 0x0011_e012, slot, 0x0000_4001, 0, 0x0000_4001, first,
        0x0700_00ad, 0x0011_e000, slot + 1, 0x0000_4001, 0, 0x0000_4001, 5,
        // The middle tile starts unmapped. The third aliases the first.
        0x0700_00a6, 0x0011_e012, slot, 0x0000_4001, 65536, 0x0000_4001, second,
        // ld_raw_s r0.x, r0.z, l(65536), u0; check_access_fully_mapped r0.z, r0.z
        0x0900_00e2, 0x0010_0012, 0, 0x0010_0042, 0, 0x0000_4001, 65536, 0x0011_e006, slot,
        0x0500_00ea, 0x0010_0042, 0, 0x0010_002a, 0,
        0x0700_00a5, 0x0010_0022, 0, 0x0000_4001, 131072, 0x0011_e006, slot,
        0x0700_00a6, 0x0011_e072, slot + 2, 0x0000_4001, 0, 0x0010_0e46, 0,
        0x0100_003e,
    ]);
    shader(
        if pixel { 0x50 } else { 0x0005_0050 },
        &[],
        &[],
        &instructions,
    )
}

#[allow(dead_code)]
pub fn extended_uav_shader(pixel: bool, slots: &[u32], value_base: u32) -> Vec<u8> {
    let mut instructions = Vec::new();
    for &slot in slots {
        instructions.extend([0x0300_009d, 0x0011_e000, slot]);
    }
    if !pixel {
        instructions.extend([0x0400_009b, 1, 1, 1]);
    }
    for &slot in slots {
        instructions.extend([
            0x0700_00a6,
            0x0011_e012,
            slot,
            0x0000_4001,
            4,
            0x0000_4001,
            value_base + slot,
        ]);
    }
    instructions.push(0x0100_003e);
    shader(
        if pixel { 0x50 } else { 0x0005_0050 },
        &[],
        &[],
        &instructions,
    )
}

#[allow(dead_code)]
pub fn extended_texture_uav_shader(pixel: bool, slot: u32, value: u32) -> Vec<u8> {
    let mut instructions = vec![0x0400_189c, 0x0011_e000, slot, 0x4444];
    if pixel {
        instructions.extend([0x0200_0068, 1]);
        instructions.extend([
            0x0c00_00b4,
            0x0010_0012,
            0,
            0x0011_e000,
            slot,
            0x4002,
            1,
            0,
            0,
            0,
            0x4001,
            value,
        ]);
    } else {
        instructions.extend([0x0400_009b, 1, 1, 1]);
        instructions.extend([
            0x0d00_00a4,
            0x0011_e0f2,
            slot,
            0x4002,
            1,
            0,
            0,
            0,
            0x4002,
            value,
            0,
            0,
            0,
        ]);
    }
    instructions.push(0x0100_003e);
    shader(
        if pixel { 0x50 } else { 0x0005_0050 },
        &[],
        &[],
        &instructions,
    )
}

#[allow(dead_code)]
pub fn wide_typed_uav_copy_shader(pixel: bool) -> Vec<u8> {
    let mut code = Vec::new();
    for slot in 0..64 {
        let dimension = if slot % 2 == 0 { 3 } else { 8 };
        let component = [0x4444, 0x3333, 0x5555][slot as usize % 3];
        code.extend([
            0x0400_009c | (dimension << 11),
            0x0011_e000,
            slot,
            component,
        ]);
    }
    code.extend([0x0200_0068, 1]);
    if !pixel {
        code.extend([0x0400_009b, 1, 1, 1]);
    }
    let source = u32::from(pixel);
    for slot in 0..64 {
        let layer = slot % 2;
        #[rustfmt::skip]
        let copy = [
            0x0a00_00a3, 0x0010_00f2, 0, 0x4002, source, 0, layer, 0, 0x0011_ee46, slot,
            0x0a00_00a4, 0x0011_e0f2, slot, 0x4002, source + 1, 0, layer, 0, 0x0010_0e46, 0,
        ];
        code.extend(copy);
    }
    code.push(0x0100_003e);
    shader(if pixel { 0x50 } else { 0x0005_0050 }, &[], &[], &code)
}

#[allow(dead_code)]
pub fn compute_add_structured_word(value: u32) -> Vec<u8> {
    #[rustfmt::skip]
    let instructions = [
        0x0400_009e, 0x0011_e000, 0, 4, // dcl_uav_structured u0, stride 4
        0x0400_009b, 1, 1, 1, // dcl_thread_group
        0x0a00_00ad, 0x0011_e000, 0, 0x0000_4002, 0, 0, 0, 0, 0x0000_4001, value,
        0x0100_003e,
    ];
    shader(0x0005_0050, &[], &[], &instructions)
}

#[allow(dead_code)]
pub fn compute_group_statistics_shader() -> Vec<u8> {
    shader(0x0005_0050, &[], &[], &[0x0400_009b, 3, 4, 5, 0x0100_003e])
}

#[allow(dead_code)]
pub fn compute_all_buffer_srvs_shader() -> Vec<u8> {
    compute_buffer_srv_file(128)
}

#[allow(dead_code)]
pub fn compute_buffer_srv_file(count: u32) -> Vec<u8> {
    let mut code = Vec::new();
    for slot in 0..count {
        code.extend([0x0300_00a1, 0x0010_7000, slot]);
    }
    #[rustfmt::skip]
    code.extend([
        0x0400_009e, 0x0011_e000, 0, 4,
        0x0400_189c, 0x0011_e000, 1, 0x4444,
        0x0200_0068, 1, 0x0400_009b, 1, 1, 1,
        0x0500_0036, 0x0010_0012, 0, 0x4001, 0,
    ]);
    for slot in 0..count {
        #[rustfmt::skip]
        code.extend([
            0x0700_00a5, 0x0010_0022, 0, 0x4001, 0, 0x0010_7006, slot,
            0x0700_001e, 0x0010_0012, 0, 0x0010_000a, 0, 0x0010_001a, 0,
        ]);
    }
    #[rustfmt::skip]
    code.extend([
        0x0900_00a8, 0x0011_e012, 0, 0x4001, 0, 0x4001, 0, 0x0010_000a, 0,
        0x0700_00a4, 0x0011_e0f2, 1, 0x4001, 0, 0x0010_0006, 0,
        0x0100_003e,
    ]);
    shader(0x0005_0050, &[], &[], &code)
}

#[allow(dead_code)]
pub fn pixel_buffer_srv_file(count: u32, writable: bool) -> Vec<u8> {
    let mut code = Vec::new();
    for slot in 0..count {
        code.extend([0x0300_00a1, 0x0010_7000, slot]);
    }
    if writable {
        code.extend([0x0300_009d, 0x0011_e000, 1]); // RWByteAddressBuffer u1
    }
    #[rustfmt::skip]
    code.extend([
        0x0300_0065, 0x0010_20f2, 0,
        0x0200_0068, 2,
        0x0800_0036, 0x0010_00f2, 0, 0x4002, 0, 0, 0, 0x3f80_0000,
    ]);
    for slot in 0..count {
        #[rustfmt::skip]
        code.extend([
            0x0700_00a5, 0x0010_0012, 1, 0x4001, 0, 0x0010_7006, slot,
            0x0700_0000, 0x0010_0012, 0, 0x0010_000a, 0, 0x0010_000a, 1,
        ]);
    }
    if writable {
        code.extend([0x0700_00a6, 0x0011_e012, 1, 0x4001, 0, 0x0010_000a, 0]);
    }
    #[rustfmt::skip]
    code.extend([
        0x0500_0036, 0x0010_20f2, 0, 0x0010_0e46, 0,
        0x0100_003e,
    ]);
    shader(0x50, &[], &[("SV_Target", 64, 0)], &code)
}

#[allow(dead_code)]
pub fn compute_full_resource_registers_shader() -> Vec<u8> {
    let mut code = Vec::new();
    for slot in 0..8 {
        code.extend([0x0480_009e, 0x0011_e000, slot, 4]);
    }
    for slot in 0..14 {
        code.extend([0x0400_0059, 0x0020_8e46, slot, 1]);
    }
    for slot in 0..64 {
        code.extend([0x0300_00a1, 0x0010_7000, slot]);
    }
    for slot in 64..128 {
        let component = if slot < 96 { 0x4444 } else { 0x5555 };
        code.extend([0x0400_1858, 0x0010_7000, slot, component]);
    }
    #[rustfmt::skip]
    code.extend([
       0x0200_0068, 2, 0x0400_009b, 1, 1, 1,
       0x0500_0036, 0x0010_0012, 0, 0x4001, 0,
    ]);
    for slot in 0..128 {
        if slot < 64 {
            code.extend([0x0700_00a5, 0x0010_0022, 0, 0x4001, 0, 0x0010_7006, slot]);
        } else {
            #[rustfmt::skip]
            code.extend([
                0x0a00_002d, 0x0010_0022, 0, 0x4002, 0, 0, 0, 0, 0x0010_7006, slot,
            ]);
            if slot >= 96 {
                code.extend([0x0500_001c, 0x0010_0022, 0, 0x0010_001a, 0]);
            }
        }
        code.extend([0x0700_001e, 0x0010_0012, 0, 0x0010_000a, 0, 0x0010_001a, 0]);
    }
    for slot in 0..14 {
        #[rustfmt::skip]
        code.extend([0x0800_001e, 0x0010_0012, 0, 0x0010_000a, 0, 0x0020_800a, slot, 0]);
    }
    for slot in 0..8 {
        #[rustfmt::skip]
        code.extend([
            0x0500_00b2, 0x0010_0012, 1, 0x0011_e000, slot,
            0x0700_001e, 0x0010_0022, 1, 0x0010_000a, 0, 0x4001, slot,
            0x0900_00a8, 0x0011_e012, slot, 0x0010_000a, 1, 0x4001, 0, 0x0010_001a, 1,
        ]);
    }
    code.push(0x0100_003e);
    shader(0x0005_0050, &[], &[], &code)
}

#[allow(dead_code)]
pub fn coherent_compute_shader(coherent: bool, texture: bool) -> Vec<u8> {
    coherent_compute_program(coherent, texture, None, false)
}

#[allow(dead_code)]
pub fn conditional_coherent_compute_shader(divergent: bool, looped: bool) -> Vec<u8> {
    coherent_compute_program(true, false, Some((divergent, looped, true, false)), false)
}

#[allow(dead_code)]
pub fn divergent_memory_fence_shader(intervening_load: bool) -> Vec<u8> {
    coherent_compute_program(
        true,
        false,
        Some((true, false, false, intervening_load)),
        false,
    )
}

#[allow(dead_code)]
pub fn conditional_full_tgsm_shader() -> Vec<u8> {
    coherent_compute_program(true, false, Some((false, true, true, false)), true)
}

fn coherent_compute_program(
    coherent: bool,
    texture: bool,
    branch: Option<(bool, bool, bool, bool)>,
    shared: bool,
) -> Vec<u8> {
    #[rustfmt::skip]
    let mut code = vec![
        0x0400_009e | (u32::from(coherent) << 16), 0x0011_e000, 0, 4,
        0x0200_005f, 0x0002_1032, // vThreadGroupID.xy
        0x0200_005f, 0x0002_4000, // vThreadIDInGroupFlattened
        0x0200_0068, 2,
        0x0400_009b, 2, 1, 1,
        // Index two lanes of each group in a 2x2 dispatch.
        0x0600_0029, 0x0010_0012, 0, 0x0002_101a, 0x4001, 1,
        0x0600_001e, 0x0010_0012, 0, 0x0010_000a, 0, 0x0002_100a,
        0x0700_0029, 0x0010_0012, 0, 0x0010_000a, 0, 0x4001, 1,
        0x0600_001e, 0x0010_0012, 0, 0x0010_000a, 0, 0x0002_400a,
        0x0700_001e, 0x0010_0022, 0, 0x0010_000a, 0, 0x4001, 101,
        0x0700_001e, 0x0010_0012, 0, 0x0010_000a, 0, 0x4001, 1,
        0x0900_00a8, 0x0011_e012, 0, 0x0010_000a, 0, 0x4001, 0, 0x0010_001a, 0,
        0x0100_48be, // DeviceMemoryBarrierWithGroupSync()
        0x0500_0036, 0x0010_0012, 1, 0x4001, 0xffff_ffff,
        0x0200_001f, 0x0002_400a, // if_z vThreadIDInGroupFlattened
        0x0c00_00b4, 0x0010_0012, 1, 0x0011_e000, 0, 0x4002, 0, 0, 0, 0, 0x4001, 1,
        0x0100_0015, // endif
        0x0100_48be,
        0x0700_0020, 0x0010_0022, 1, 0x0010_000a, 1, 0x4001, 3,
        0x0304_001f, 0x0010_001a, 1, // if_nz last group
        0x0500_0036, 0x0010_0082, 1, 0x4001, 0,
    ];
    if texture {
        code.splice(4..4, [0x0401_189c, 0x0011_e000, 1, 0x4444]);
        let fence = code.iter().position(|&token| token == 0x0100_48be).unwrap();
        #[rustfmt::skip]
        code.splice(fence..fence, [
            0x0500_0036, 0x0010_0042, 0, 0x4001, 0,
            0x0700_00a4, 0x0011_e0f2, 1, 0x0010_0a86, 0, 0x0010_0556, 0,
        ]);
    }
    if shared {
        code.splice(4..4, [0x0400_009f, 0x0011_f000, 0, 32_768]);
        let fence = code.iter().position(|&token| token == 0x0100_48be).unwrap();
        #[rustfmt::skip]
        code.splice(fence..fence, [
            0x0600_0029, 0x0010_0082, 0, 0x0002_400a, 0x4001, 2,
            0x0700_00a6, 0x0011_f012, 0, 0x0010_003a, 0, 0x0010_001a, 0,
            0x0a00_00ad, 0x0011_f000, 0, 0x4002, 8, 0, 0, 0, 0x4001, 0,
            0x0100_18be,
        ]);
        let fence = code
            .iter()
            .rposition(|&token| token == 0x0100_48be)
            .unwrap();
        #[rustfmt::skip]
        code.splice(fence..fence, [
            0x0700_00a5, 0x0010_0022, 0, 0x0010_003a, 0, 0x0011_f006, 0,
            0x0900_00a8, 0x0011_e012, 0, 0x0010_000a, 0, 0x4001, 0, 0x0010_001a, 0,
        ]);
    }
    if let Some((divergent, looped, rendezvous, intervening_load)) = branch {
        let condition = if divergent { 0x0002_400a } else { 0x0002_100a };
        let sync = if rendezvous { 0x0100_48be } else { 0x0100_40be };
        let fence = code.iter().position(|&token| token == 0x0100_48be).unwrap();
        #[rustfmt::skip]
        let mut conditional = vec![
            0x0600_0020, 0x0010_0042, 0, condition, 0x4001, 0, // ieq r0.z, id.x, 0
            0x0304_001f, 0x0010_002a, 0,
        ];
        if intervening_load {
            #[rustfmt::skip]
            conditional.extend([
                0x0500_0036, 0x0010_0042, 0, 0x4001, 0, // overwrite the saved branch's input
                sync,
                0x0900_00a7, 0x0010_0082, 0, 0x0010_000a, 0, 0x4001, 0, 0x0011_e006, 0,
                0x0700_001e, 0x0010_0082, 0, 0x0010_003a, 0, 0x4001, 7,
                0x0900_00a8, 0x0011_e012, 0, 0x0010_000a, 0, 0x4001, 0, 0x0010_003a, 0,
            ]);
        } else {
            conditional.push(sync);
        }
        conditional.extend([0x0100_0012, sync, 0x0100_0015]); // else; sync; endif
        code.splice(
            fence..fence + 1,
            looped
                .then_some(0x0100_0030)
                .into_iter()
                .chain(conditional)
                .chain(
                    looped
                        .then_some([0x0100_0002, 0x0100_0016])
                        .into_iter()
                        .flatten(),
                ),
        );
    }
    for slot in 1..9 {
        if texture {
            #[rustfmt::skip]
            code.extend([
                0x0a00_00a3, 0x0010_0042, 1, 0x4002, slot, 0, 0, 0, 0x0011_e006, 1,
            ]);
        } else {
            #[rustfmt::skip]
            code.extend([
                0x0900_00a7, 0x0010_0042, 1, 0x4001, slot, 0x4001, 0, 0x0011_e006, 0,
            ]);
        }
        #[rustfmt::skip]
        code.extend([
            0x0700_001e, 0x0010_0082, 1, 0x0010_003a, 1, 0x0010_002a, 1,
        ]);
    }
    #[rustfmt::skip]
    code.extend([
        0x0900_00a8, 0x0011_e012, 0, 0x4001, 9, 0x4001, 0, 0x0010_003a, 1,
        0x0100_0015,
        0x0100_003e,
    ]);
    shader(0x0005_0050, &[], &[], &code)
}

#[allow(dead_code)]
pub fn coherent_compute_range_shader(width: u32, height: u32) -> Vec<u8> {
    #[rustfmt::skip]
    let code = [
        0x0401_009e, 0x0011_e000, 0, 4, // globally coherent RWStructuredBuffer<uint> u0
        0x0400_009f, 0x0011_f000, 0, 4, // one shared value per guest workgroup
        0x0200_005f, 0x0002_1072, // vThreadGroupID.xyz
        0x0200_005f, 0x0002_0012, // vThreadID.x
        0x0200_005f, 0x0002_4000, // vThreadIDInGroupFlattened
        0x0200_0068, 1,
        0x0400_009b, 2, 1, 1,
        0x0200_001f, 0x0002_400a, // if_z vThreadIDInGroupFlattened
        0x0c00_00b4, 0x0010_0012, 0, 0x0011_e000, 0, 0x4002, 0, 0, 0, 0, 0x4001, 1,
        0x0700_00a6, 0x0011_f012, 0, 0x4001, 0, 0x0010_000a, 0,
        0x0100_0015, // endif
        0x0100_58be, // all memory barrier with group sync
        0x0700_00a5, 0x0010_0022, 0, 0x4001, 0, 0x0011_f006, 0,
        0x0700_0029, 0x0010_0022, 0, 0x0010_001a, 0, 0x4001, 10,
        0x0600_003c, 0x0010_0022, 0, 0x0010_001a, 0, 0x0002_000a, // old << 10 | global x
        0x0700_0023, 0x0010_0012, 0, 0x0002_102a, 0x4001, height, 0x0002_101a,
        0x0800_0023, 0x0010_0012, 0, 0x0010_000a, 0, 0x4001, width, 0x0002_100a,
        0x0800_0023, 0x0010_0012, 0, 0x0010_000a, 0, 0x4001, 2, 0x0002_400a,
        0x0700_001e, 0x0010_0012, 0, 0x0010_000a, 0, 0x4001, 1,
        0x0900_00a8, 0x0011_e012, 0, 0x0010_000a, 0, 0x4001, 0, 0x0010_001a, 0,
        0x0100_003e,
    ];
    shader(0x0005_0050, &[], &[], &code)
}

#[allow(dead_code)]
pub fn read_only_compute_fence_shader(varying_address: bool) -> Vec<u8> {
    let index = if varying_address {
        0x0002_400a
    } else {
        0x0002_100a
    };
    #[rustfmt::skip]
    let code = [
        0x0400_009e, 0x0011_e000, 0, 4, // structured u0
        0x0300_00a1, 0x0010_7000, 0, // raw t0
        0x0200_005f, 0x0002_1012,
        0x0200_005f, 0x0002_4000,
        0x0200_0068, 1,
        0x0400_009b, 2, 1, 1,
        0x0600_0029, 0x0010_0012, 0, index, 0x4001, 2,
        0x0700_00a5, 0x0010_0022, 0, 0x0010_000a, 0, 0x0010_7006, 0, // ld_raw r0.y, r0.x, t0.xxxx
        0x0304_001f, 0x0010_001a, 0,
        0x0100_48be,
        0x0600_0029, 0x0010_0042, 0, 0x0002_100a, 0x4001, 1,
        0x0600_001e, 0x0010_0042, 0, 0x0010_002a, 0, 0x0002_400a,
        0x0900_00a8, 0x0011_e012, 0, 0x0010_002a, 0, 0x4001, 0, 0x4001, 77,
        0x0100_0015,
        0x0100_003e,
    ];
    shader(0x0005_0050, &[], &[], &code)
}

#[allow(dead_code)]
pub fn computed_selector_compute_fence(indexable: bool, varying: bool) -> Vec<u8> {
    #[rustfmt::skip]
    let mut code = vec![
        0x0400_009e, 0x0011_e000, 0, 4,
        0x0200_005f, 0x0002_4000,
        0x0200_0068, 1,
        0x0400_009b, 2, 1, 1,
    ];
    if indexable {
        #[rustfmt::skip]
        code.extend([
            0x0400_0069, 0, 2, 1, // x0[2], one component
            0x0600_0036, 0x0020_3012, 0, 0, 0x4001, 1,
            0x0600_0036, 0x0020_3012, 0, 1, 0x4001, u32::from(!varying),
            0x0400_0036, 0x0010_0012, 0, 0x0002_400a,
            0x0504_001f, 0x0420_300a, 0, 0x0010_000a, 0, // if_nz x0[r0.x].x
        ]);
    } else {
        #[rustfmt::skip]
        code.extend([
            0x0400_0036, 0x0010_0012, 0, 0x0002_400a,
        ]);
        if varying {
            code.extend([0x0600_0057, 0x0010_0012, 0, 0x0002_400a, 0x4001, 1]);
        } else {
            // Overwrite the varying temporary. The prior definition must not
            // cause rejection when the new expression always evaluates to zero.
            code.extend([0x0700_0057, 0x0010_0012, 0, 0x0010_000a, 0, 0x0010_000a, 0]);
        }
        code.extend([0x0300_001f, 0x0010_000a, 0]); // if_z r0.x
    }
    #[rustfmt::skip]
    code.extend([
        0x0100_48be,
        0x0800_00a8, 0x0011_e012, 0, 0x0002_400a, 0x4001, 0, 0x4001, 77,
        0x0100_0015,
        0x0100_003e,
    ]);
    shader(0x0005_0050, &[], &[], &code)
}

#[allow(dead_code)]
pub fn shared_selector_compute_fence(varying_address: bool) -> Vec<u8> {
    let address = if varying_address { 0x0010_000a } else { 0x4001 };
    #[rustfmt::skip]
    let code = [
        0x0400_009e, 0x0011_e000, 0, 4,
        0x0400_009f, 0x0011_f000, 0, 16,
        0x0200_005f, 0x0002_4000,
        0x0200_0068, 1,
        0x0400_009b, 2, 1, 1,
        0x0600_0029, 0x0010_0012, 0, 0x0002_400a, 0x4001, 2,
        0x0600_0020, 0x0010_0022, 0, 0x0002_400a, 0x4001, 0,
        0x0700_00a6, 0x0011_f012, 0, 0x0010_000a, 0, 0x0010_001a, 0,
        0x0100_18be, // all lanes publish their initial shared words
        0x0700_00a5, 0x0010_0022, 0, address, 0, 0x0011_f006, 0,
        0x0304_001f, 0x0010_001a, 0,
        0x0100_18be, // all lanes enter when they read the same shared value
        0x0800_00a8, 0x0011_e012, 0, 0x0002_400a, 0x4001, 0, 0x4001, 77,
        0x0100_0015,
        0x0100_003e,
    ];
    shader(0x0005_0050, &[], &[], &code)
}

#[allow(dead_code)]
pub fn compute_ordinary_subroutine_shader(
    fence: bool,
    conditional_target: u32,
    nested_target: u32,
) -> Vec<u8> {
    const LABEL: u32 = 0x0010_a000;
    #[rustfmt::skip]
    let mut code = vec![
        0x0400_009e, 0x0011_e000, 0, 4, // structured u0
        0x0200_005f, 0x0002_4000,
        0x0200_0068, 1,
        0x0400_009b, 2, 1, 1,
        0x0600_001e, 0x0010_0012, 0, 0x0002_400a, 0x4001, 1,
        0x0300_0004, LABEL, 0, // call l0
        0x0404_0005, 0x0002_400a, LABEL, conditional_target, // callc_nz local_index, l1
        0x0800_00a8, 0x0011_e012, 0, 0x0002_400a, 0x4001, 0, 0x0010_000a, 0,
        0x0100_003e,
        0x0300_002c, LABEL, 0,
    ];
    if fence {
        // Unused full-size declaration must not consume the scheduler's scratch.
        code.splice(4..4, [0x0400_009f, 0x0011_f000, 0, 32_768]);
        code.push(0x0100_48be);
    }
    #[rustfmt::skip]
    code.extend([
        0x0700_001e, 0x0010_0012, 0, 0x0010_000a, 0, 0x4001, 10,
        0x0100_003e,
        0x0300_002c, LABEL, 1,
        0x0300_0004, LABEL, nested_target, // nested call l2
        0x0700_001e, 0x0010_0012, 0, 0x0010_000a, 0, 0x4001, 100,
        0x0100_003e,
        0x0300_002c, LABEL, 2,
        0x0700_001e, 0x0010_0012, 0, 0x0010_000a, 0, 0x4001, 20,
        0x0204_003f, 0x0002_400a, // retc_nz local_index
        0x0700_001e, 0x0010_0012, 0, 0x0010_000a, 0, 0x4001, 1000,
        0x0100_003e,
    ]);
    shader(0x0005_0050, &[], &[], &code)
}

#[allow(dead_code)]
pub fn compute_subroutine_stack_limit_shader() -> Vec<u8> {
    const LABEL: u32 = 0x0010_a000;
    #[rustfmt::skip]
    let mut code = vec![
        0x0400_009e, 0x0011_e000, 0, 4,
        0x0200_0068, 1,
        0x0400_009b, 1, 1, 1,
        0x0500_0036, 0x0010_0012, 0, 0x4001, 0,
        0x0300_0004, LABEL, 0,
        0x0900_00a8, 0x0011_e012, 0, 0x4001, 0, 0x4001, 0, 0x0010_000a, 0,
        0x0100_003e,
    ];
    for label in 0..33 {
        #[rustfmt::skip]
        code.extend([
            0x0300_002c, LABEL, label,
            0x0700_001e, 0x0010_0012, 0, 0x0010_000a, 0, 0x4001, 1,
        ]);
        if label < 32 {
            code.extend([0x0300_0004, LABEL, label + 1]);
        }
        code.push(0x0100_003e);
    }
    shader(0x0005_0050, &[], &[], &code)
}

#[allow(dead_code)]
pub fn position_subroutine_vertex_shader() -> Vec<u8> {
    #[rustfmt::skip]
    let code = [
        0x0300_005f, 0x0010_10f2, 0,
        0x0400_0067, 0x0010_20f2, 0, 1,
        0x0300_0004, 0x0010_a000, 73,
        0x0100_003e,
        0x0300_002c, 0x0010_a000, 73,
        0x0500_0036, 0x0010_20f2, 0, 0x0010_1e46, 0,
        0x0100_003e,
    ];
    shader(
        0x0001_0050,
        &[("POSITION", 0, 0)],
        &[("SV_Position", 1, 0)],
        &code,
    )
}

#[allow(dead_code)]
pub fn derivative_subroutine_pixel_shader() -> Vec<u8> {
    const LABEL: u32 = 0x0010_a000;
    #[rustfmt::skip]
    let code = [
        0x0400_2064, 0x0010_1012, 0, 1,
        0x0300_0065, 0x0010_20f2, 0,
        0x0200_0068, 2,
        0x0500_001c, 0x0010_0012, 0, 0x0010_1006, 0,
        0x0500_0036, 0x0010_0012, 1, 0x4001, 0,
        0x0504_0005, 0x0010_000a, 0, LABEL, 11,
        0x0500_007a, 0x0010_2012, 0, 0x0010_0006, 1, // deriv_rtx_coarse after reconvergence
        0x0800_0036, 0x0010_20e2, 0, 0x4002, 0, 0, 0, 1f32.to_bits(),
        0x0100_003e,
        0x0300_002c, LABEL, 11,
        0x0300_0004, LABEL, 13,
        0x0100_003e,
        0x0300_002c, LABEL, 13,
        0x0500_0036, 0x0010_0012, 1, 0x4001, 0.25f32.to_bits(),
        0x0304_003f, 0x0010_000a, 0,
        0x0500_0036, 0x0010_0012, 1, 0x4001, 100f32.to_bits(),
        0x0100_003e,
    ];
    shader(
        0x50,
        &[("SV_Position", 1, 0)],
        &[("SV_Target", 64, 0)],
        &code,
    )
}

#[allow(dead_code)]
pub fn divergent_loop_fence_shader() -> Vec<u8> {
    #[rustfmt::skip]
    let code = [
        0x0401_009e, 0x0011_e000, 0, 4,
        0x0200_005f, 0x0002_4000,
        0x0400_009b, 2, 1, 1,
        0x0100_0030,
        0x0204_0003, 0x0002_400a, // breakc_nz vThreadIDInGroupFlattened
        0x0900_00a8, 0x0011_e012, 0, 0x4001, 0, 0x4001, 0, 0x4001, 42,
        0x0100_40be, // pure device fence, no rendezvous
        0x0100_0002,
        0x0100_0016,
        0x0100_003e,
    ];
    shader(0x0005_0050, &[], &[], &code)
}

#[allow(dead_code)]
pub fn divergent_switch_fence_shader() -> Vec<u8> {
    #[rustfmt::skip]
    let code = [
        0x0401_009e, 0x0011_e000, 0, 4,
        0x0200_005f, 0x0002_4000,
        0x0400_009b, 2, 1, 1,
        0x0200_004c, 0x0002_400a, // switch vThreadIDInGroupFlattened
        0x0300_0006, 0x4001, 0, // case 0
        0x0900_00a8, 0x0011_e012, 0, 0x4001, 0, 0x4001, 0, 0x4001, 42,
        0x0100_40be,
        0x0100_0002,
        0x0100_000a, // default
        0x0900_00a8, 0x0011_e012, 0, 0x4001, 1, 0x4001, 0, 0x4001, 77,
        0x0100_0002,
        0x0100_0017,
        0x0100_003e,
    ];
    shader(0x0005_0050, &[], &[], &code)
}

#[allow(dead_code)]
pub fn retired_lane_full_tgsm_fence_shader() -> Vec<u8> {
    #[rustfmt::skip]
    let code = [
        0x0400_009e, 0x0011_e000, 0, 4,
        0x0400_009f, 0x0011_f000, 0, 32_768, // Full TGSM, including both scratch words.
        0x0200_005f, 0x0002_4000,
        0x0200_0068, 1,
        0x0400_009b, 2, 1, 1,
        0x0600_0029, 0x0010_0012, 0, 0x0002_400a, 0x4001, 2, // byte offset
        0x0600_001e, 0x0010_0022, 0, 0x0002_400a, 0x4001, 17, // payload
        0x0700_00a6, 0x0011_f012, 0, 0x0010_000a, 0, 0x0010_001a, 0,
        0x0100_18be, // All lanes must publish their TGSM write before reading.
        0x0204_003f, 0x0002_400a, // retc_nz vThreadIDInGroupFlattened
        0x0100_10be, // A pure workgroup-memory fence after lane 1 has exited.
        0x0700_00a5, 0x0010_0042, 0, 0x4001, 0, 0x0011_f006, 0,
        0x0700_00a5, 0x0010_0082, 0, 0x4001, 4, 0x0011_f006, 0,
        0x0700_001e, 0x0010_0012, 0, 0x0010_002a, 0, 0x0010_003a, 0,
        0x0900_00a8, 0x0011_e012, 0, 0x4001, 0, 0x4001, 0, 0x0010_000a, 0,
        0x0100_003e,
    ];
    shader(0x0005_0050, &[], &[], &code)
}

#[allow(dead_code)]
pub fn compute_workgroup_exchange_shader() -> Vec<u8> {
    #[rustfmt::skip]
    let instructions = [
        0x0400_009e, 0x0011_e000, 0, 4, // dcl_uav_structured u0, stride 4
        0x0400_009f, 0x0011_f000, 0, 16, // dcl_tgsm_raw g0, 16 bytes
        0x0500_00a0, 0x0011_f000, 1, 4, 4, // dcl_tgsm_structured g1, four records
        0x0200_005f, 0x0002_0012, // dcl_input vThreadID.x
        0x0200_005f, 0x0002_4000, // dcl_input vThreadIDInGroupFlattened
        0x0200_0068, 3, // dcl_temps 3
        0x0400_009b, 4, 1, 1, // dcl_thread_group 4, 1, 1
        0x0600_0029, 0x0010_0012, 0, 0x0002_400a, 0x0000_4001, 2, // ishl r0.x, group index, 2
        0x0600_001e, 0x0010_0022, 0, 0x0002_400a, 0x0000_4001, 11, // iadd r0.y, group index, 11
        0x0700_00a6, 0x0011_f012, 0, 0x0010_000a, 0, 0x0010_001a, 0, // store_raw g0.x, r0.x, r0.y
        0x0600_001e, 0x0010_0042, 0, 0x0002_400a, 0x0000_4001, 1, // iadd r0.z, group index, 1
        0x0700_0001, 0x0010_0042, 0, 0x0010_002a, 0, 0x0000_4001, 3, // and r0.z, r0.z, 3
        0x0700_0029, 0x0010_0082, 0, 0x0010_002a, 0, 0x0000_4001, 2, // ishl r0.w, r0.z, 2
        0x0100_18be, // sync_g_t
        0x0700_00a5, 0x0010_0012, 1, 0x0010_003a, 0, 0x0011_f006, 0, // ld_raw r1.x, r0.w, g0
        0x0800_00a8, 0x0011_f012, 1, 0x0002_400a, 0x0000_4001, 0, 0x0010_000a, 1,
        0x0100_18be, // sync_g_t
        0x0900_00a7, 0x0010_0012, 2, 0x0010_002a, 0, 0x0000_4001, 0, 0x0011_f006, 1,
        0x0800_00a8, 0x0011_e012, 0, 0x0002_000a, 0x0000_4001, 0, 0x0010_000a, 2,
        0x0100_003e,
    ];
    shader(0x0005_0050, &[], &[], &instructions)
}

#[allow(dead_code)]
pub fn compute_structured_atomic_shader() -> Vec<u8> {
    #[rustfmt::skip]
    let instructions = [
        0x0400_009e, 0x0011_e000, 0, 16, // dcl_uav_structured u0, stride 16
        0x0200_0068, 1, // dcl_temps 1
        0x0400_009b, 1, 1, 1, // dcl_thread_group 1, 1, 1
        // atomic_iadd u0, l(0,0,0,0), l(3)
        0x0a00_00ad, 0x0011_e000, 0, 0x0000_4002, 0, 0, 0, 0, 0x0000_4001, 3,
        // imm_atomic_imin r0.x, u0, l(0,4,0,0), l(-8)
        0x0c00_00bb, 0x0010_0012, 0, 0x0011_e000, 0, 0x0000_4002, 0, 4, 0, 0, 0x0000_4001, 0xffff_fff8,
        // imm_atomic_cmp_exch r0.y, u0, l(0,8,0,0), l(4), l(9)
        0x0e00_00b9, 0x0010_0022, 0, 0x0011_e000, 0, 0x0000_4002, 0, 8, 0, 0, 0x0000_4001, 4, 0x0000_4001, 9,
        0x0900_00a8, 0x0011_e012, 0, 0x0000_4001, 0, 0x0000_4001, 12, 0x0010_000a, 0,
        0x0100_003e,
    ];
    shader(0x0005_0050, &[], &[], &instructions)
}

#[allow(dead_code)]
pub fn compute_float_to_integer_shader() -> Vec<u8> {
    #[rustfmt::skip]
    let instructions = [
        0x0400_009e, 0x0011_e000, 0, 16, // dcl_uav_structured u0, stride 16
        0x0200_0068, 2, // dcl_temps 2
        0x0400_009b, 1, 1, 1, // dcl_thread_group 1, 1, 1
        // ftoi r0, l(+inf, -inf, qNaN, -1.75); ftou r1, same lanes
        0x0800_001b, 0x0010_00f2, 0, 0x0000_4002, 0x7f80_0000, 0xff80_0000, 0x7fc0_0001, 0xbfe0_0000,
        0x0800_001c, 0x0010_00f2, 1, 0x0000_4002, 0x7f80_0000, 0xff80_0000, 0x7fc0_0001, 0xbfe0_0000,
        0x0900_00a8, 0x0011_e0f2, 0, 0x0000_4001, 0, 0x0000_4001, 0, 0x0010_0e46, 0,
        0x0900_00a8, 0x0011_e0f2, 0, 0x0000_4001, 1, 0x0000_4001, 0, 0x0010_0e46, 1,
        0x0100_003e,
    ];
    shader(0x0005_0050, &[], &[], &instructions)
}

#[allow(dead_code)]
pub fn compute_bit_operations_shader() -> Vec<u8> {
    let mut words = vec![
        0x0400_009e,
        0x0011_e000,
        0,
        16,
        0x0200_0068,
        2,
        0x0400_009b,
        1,
        1,
        1,
    ];
    let mut section = 0;
    let mut instruction = |opcode, sources: &[[u32; 4]], pair: bool| {
        let results = if pair { 2 } else { 1 };
        words.push(((1 + 2 * results + 5 * sources.len()) as u32) << 24 | opcode);
        for register in 0..results as u32 {
            words.extend([0x0010_00f2, register]);
        }
        for source in sources {
            words.push(0x4002);
            words.extend(source);
        }
        for register in 0..results as u32 {
            words.extend([
                0x0900_00a8,
                0x0011_e0f2,
                0,
                0x4001,
                section,
                0x4001,
                0,
                0x0010_0e46,
                register,
            ]);
            section += 1;
        }
    };
    let bits = [0, 0x1000_0000, 0x8800_0000, u32::MAX];
    instruction(134, &[bits], false);
    instruction(135, &[bits], false);
    instruction(136, &[bits], false);
    instruction(137, &[bits], false);
    instruction(141, &[bits], false);
    let width = [32, 4, 7, 1];
    let offset = [0, 4, 30, 5];
    let value = [u32::MAX, 0x90, 0xc000_0000, 0x20];
    instruction(138, &[width, offset, value], false);
    instruction(139, &[width, offset, value], false);
    instruction(140, &[width, offset, value, [0xa5a5_a5a5; 4]], false);
    instruction(
        130,
        &[[0x3f80_1fff, 0x4780_0000, 0xb380_0000, 0x7f80_0000]],
        false,
    );
    instruction(
        131,
        &[[0xdead_3c00, 0x0000_7bff, 0x0000_8001, 0x0000_8000]],
        false,
    );
    let a = [u32::MAX, 5, 0, 7];
    let b = [1, 0, 2, 3];
    instruction(78, &[a, b], true);
    instruction(132, &[a, b], true);
    instruction(133, &[a, b], true);
    instruction(36, &[a, b], false);
    instruction(84, &[a, b], false);
    instruction(40, &[a], false);
    // Test the compiler sequence separately from the raw instructions:
    // iadd 31, -raw and preserve the no-match sentinel via movc.
    for (row, opcode) in [(19, 135), (20, 137)] {
        words.extend([0x0800_0000 | opcode, 0x0010_00f2, 0, 0x4002]);
        words.extend(bits);
        #[rustfmt::skip]
        let convert = [
            0x0800_001e, 0x0010_00f2, 1, 0x4001, 31, 0x8010_0e46, 0x41, 0,
            0x0700_0020, 0x0010_00f2, 0, 0x0010_0e46, 0, 0x4001, u32::MAX,
            0x0900_0037, 0x0010_00f2, 0, 0x0010_0e46, 0, 0x4001, u32::MAX, 0x0010_0e46, 1,
            0x0900_00a8, 0x0011_e0f2, 0, 0x4001, row, 0x4001, 0, 0x0010_0e46, 0,
        ];
        words.extend(convert);
    }
    words.push(0x0100_003e);
    shader(0x0005_0050, &[], &[], &words)
}

#[allow(dead_code)]
pub fn compute_texture_dimensions_shader(dimension: u32, unordered: bool) -> Vec<u8> {
    let (declaration, register) = if unordered {
        (0x9c, 0x0011_e000)
    } else {
        (0x58, 0x0010_7000)
    };
    #[rustfmt::skip]
    let mut words = vec![
        0x0400_009e, 0x0011_e000, 0, 16,
        0x0400_0000 | declaration | dimension << 11, register, 4, 0x5555,
        0x0200_0068, 1,
        0x0400_009b, 1, 1, 1,
    ];
    for (row, (mip, mode)) in [(0, 2), (1, 2), (99, 2), (1, 1), (99, 1), (0, 0)]
        .into_iter()
        .enumerate()
    {
        #[rustfmt::skip]
        let query = [
            0x0700_003d | mode << 11, 0x0010_00f2, 0, 0x4001, mip, register | 0xe46, 4,
            0x0900_00a8, 0x0011_e0f2, 0, 0x4001, row as u32, 0x4001, 0, 0x0010_0e46, 0,
        ];
        words.extend(query);
    }
    words.push(0x0100_003e);
    shader(0x0005_0050, &[], &[], &words)
}

#[allow(dead_code)]
pub fn mrt_depth_pixel_shader() -> Vec<u8> {
    mrt_depth_pixel_shader_with_alpha(1.0)
}

#[allow(dead_code)]
pub fn mrt_depth_pixel_shader_with_alpha(alpha: f32) -> Vec<u8> {
    #[rustfmt::skip]
    let instructions = [
        0x0300_0065, 0x0010_20f2, 0, // dcl_output o0.xyzw
        0x0300_0065, 0x0010_2032, 2, // dcl_output o2.xy
        0x0200_0065, 0x0000_c001, // dcl_output oDepth
        0x0800_0036, 0x0010_20f2, 0, 0x0000_4002, 0x3e80_0000, 0, 0, alpha.to_bits(),
        0x0500_0036, 0x0010_2032, 2, 0x0000_4001, 0x3f00_0000, // mov o2.xy, l(0.5)
        0x0400_0036, 0x0000_c001, 0x0000_4001, 0x3e80_0000, // mov oDepth, l(0.25)
        0x0100_003e,
    ];
    shader(
        0x50,
        &[],
        &[
            ("SV_Target", 64, 0),
            ("SV_Target", 64, 2),
            ("SV_Depth", 65, u32::MAX),
        ],
        &instructions,
    )
}

#[allow(dead_code)]
pub fn constant_index_vertex_shader(index: i32) -> Vec<u8> {
    #[rustfmt::skip]
    let instructions = [
        0x0300_005f, 0x0010_10f2, 0, // dcl_input v0
        0x0300_0065, 0x0010_2012, 0, // dcl_output o0.x
        0x0400_0067, 0x0010_20f2, 1, 1, // dcl_output_siv o1, position
        0x0500_0036, 0x0010_2012, 0, 0x0000_4001, index as u32, // mov o0.x, l(index)
        0x0500_0036, 0x0010_20f2, 1, 0x0010_1e46, 0, // mov o1, v0
        0x0100_003e,
    ];
    let mut bytes = shader(
        0x0001_0040,
        &[("POSITION", 0, 0)],
        &[("A", 0, 0), ("SV_Position", 1, 1)],
        &instructions,
    );
    let signatures = u32::from_le_bytes(bytes[36..40].try_into().unwrap()) as usize;
    let entry = signatures + 16;
    bytes[entry + 12] = 2; // Signed integer varying A.
    bytes[entry + 20] = 1; // .x only.
    bytes
}

#[allow(dead_code)]
pub fn packed_index_vertex_shader() -> Vec<u8> {
    #[rustfmt::skip]
    let instructions = [
        0x0300_005f, 0x0010_10f2, 0, // dcl_input v0
        0x0400_0067, 0x0010_20f2, 0, 1, // dcl_output_siv o0, position
        0x0300_0065, 0x0010_2032, 1, // dcl_output o1.xy
        0x0500_0036, 0x0010_20f2, 0, 0x0010_1e46, 0, // mov o0, v0
        0x0800_0036, 0x0010_2032, 1, 0x0000_4002, 0, 1, 0, 0, // mov o1.xy, l(0,1,0,0)
        0x0100_003e,
    ];
    let mut bytes = shader(
        0x0001_0040,
        &[("POSITION", 0, 0)],
        &[("SV_Position", 1, 0), ("B", 0, 1), ("C", 0, 1)],
        &instructions,
    );
    let signatures = u32::from_le_bytes(bytes[36..40].try_into().unwrap()) as usize;
    for (index, mask) in [(1, 1), (2, 2)] {
        let entry = signatures + 16 + index * 24;
        bytes[entry + 12] = 2; // Signed integer varying.
        bytes[entry + 20] = mask;
    }
    bytes
}

#[allow(dead_code)]
pub fn loop_vertex_shader() -> Vec<u8> {
    #[rustfmt::skip]
    let instructions = [
        0x0300_005f, 0x0010_10f2, 0, // dcl_input v0
        0x0300_0065, 0x0010_2012, 0, // dcl_output o0.x
        0x0300_0065, 0x0010_2012, 1, // dcl_output o1.x
        0x0400_0067, 0x0010_20f2, 2, 1, // dcl_output_siv o2, position
        0x0500_0036, 0x0010_2012, 0, 0x0000_4001, 0x3e00_0000, // mov o0.x, l(0.125)
        0x0500_0036, 0x0010_2012, 1, 0x0000_4001, 3, // mov o1.x, l(3)
        0x0500_0036, 0x0010_20f2, 2, 0x0010_1e46, 0, // mov o2, v0
        0x0100_003e,
    ];
    let mut bytes = shader(
        0x0001_0040,
        &[("POSITION", 0, 0)],
        &[("A", 0, 0), ("B", 0, 1), ("SV_Position", 1, 2)],
        &instructions,
    );
    let signatures = u32::from_le_bytes(bytes[36..40].try_into().unwrap()) as usize;
    bytes[signatures + 16 + 20] = 1;
    bytes[signatures + 40 + 12] = 2; // B is signed.
    bytes[signatures + 40 + 20] = 1;
    bytes
}

#[allow(dead_code)]
pub fn indexable_write_pixel_shader() -> Vec<u8> {
    #[rustfmt::skip]
    let instructions = [
        0x0300_0065, 0x0010_2012, 0, // dcl_output o0.x
        0x0200_0068, 1, // dcl_temps 1
        0x0400_0069, 0, 2, 1, // dcl_indexableTemp x0[2], 1
        0x0500_0036, 0x0010_0012, 0, 0x0000_4001, 1, // mov r0.x, l(1)
        0x0700_0036, 0x0420_3012, 0, 0x0010_000a, 0, 0x0000_4001, 0x3e80_0000,
        0x0700_0036, 0x0010_2012, 0, 0x0420_300a, 0, 0x0010_000a, 0,
        0x0100_003e,
    ];
    shader(0x50, &[], &[("SV_Target", 64, 0)], &instructions)
}

#[allow(dead_code)]
pub fn constant_vertex_shader() -> Vec<u8> {
    vertex(true, "POSITION", false)
}

#[allow(dead_code)]
pub fn vertex_shader_with_input_name(name: &str) -> Vec<u8> {
    vertex(false, name, false)
}

#[allow(dead_code)]
pub fn geometry_vertex_shader() -> Vec<u8> {
    vertex(false, "POSITION", true)
}

#[allow(dead_code)]
pub fn stream_output_format_shader(values: [[u32; 4]; 3]) -> Vec<u8> {
    let mut instructions = vec![0x0400_0067, 0x0010_20f2, 0, 1]; // SV_Position
    for register in 1..=3 {
        instructions.extend([0x0300_0065, 0x0010_20f2, register]);
    }
    for (register, [x, y, z, w]) in [[0, 0, 0, 1.0f32.to_bits()]]
        .into_iter()
        .chain(values)
        .enumerate()
    {
        instructions.extend([
            0x0800_0036,
            0x0010_20f2,
            register as u32,
            0x4002,
            x,
            y,
            z,
            w,
        ]);
    }
    instructions.push(0x0100_003e);
    let mut bytecode = shader(
        0x0001_0050,
        &[],
        &[
            ("SV_Position", 1, 0),
            ("FLOAT", 0, 1),
            ("UINT", 0, 2),
            ("SINT", 0, 3),
        ],
        &instructions,
    );
    let output = u32::from_le_bytes(bytecode[36..40].try_into().unwrap()) as usize;
    bytecode[output + 28 + 2 * 24] = 1;
    bytecode[output + 28 + 3 * 24] = 2;
    bytecode
}

#[allow(dead_code)]
pub fn textured_vertex_shader(sample: bool) -> Vec<u8> {
    #[rustfmt::skip]
    let mut instructions = vec![
        0x0400_1858, 0x0010_7000, 4, 0x5555, // texture2D<float4> t4
        0x0300_005f, 0x0010_10f2, 0, // dcl_input v0.xyzw
        0x0400_0067, 0x0010_20f2, 0, 1, // dcl_output_siv o0, position
        0x0300_0065, 0x0010_20f2, 1, // dcl_output o1, color
    ];
    if sample {
        instructions.extend([0x0300_005a, 0x0010_6000, 2]); // dcl_sampler s2
    }
    instructions.extend([0x0500_0036, 0x0010_20f2, 0, 0x0010_1e46, 0]); // mov o0, v0
    if sample {
        #[rustfmt::skip]
        instructions.extend([
            0x0e00_0048, 0x0010_20f2, 1, 0x0000_4002, 0x3f00_0000, 0x3f00_0000, 0, 0,
            0x0010_7e46, 4, 0x0010_6000, 2, 0x0000_4001, 0x3f80_0000, // sample_l o1, l(.5,.5,0,0), t4, s2, l(1)
        ]);
    } else {
        #[rustfmt::skip]
        instructions.extend([
            0x0a00_002d, 0x0010_20f2, 1, 0x0000_4002, 32, 0, 0, 0,
            0x0010_7e46, 4, // ld o1, l(32,0,0,0), t4
        ]);
    }
    instructions.push(0x0100_003e);
    shader(
        0x0001_0040,
        &[("POSITION", 0, 0)],
        &[("SV_Position", 1, 0), ("COLOR", 0, 1)],
        &instructions,
    )
}

#[allow(dead_code)]
pub fn tessellation_vertex_resources() -> Vec<u8> {
    #[rustfmt::skip]
    let mut instructions = Vec::from([
        0x0400_0059, 0x0020_8e46, 1, 1, // cb1[1]
        0x0300_00a1, 0x0010_7000, 0, // ByteAddressBuffer t0
        0x0300_005f, 0x0010_10f2, 0, // POSITION
        0x0400_0067, 0x0010_20f2, 0, 1, // SV_Position
        0x0300_0065, 0x0010_20f2, 1, // COLOR
        0x0200_0068, 2, // r0, r1
        0x0500_0036, 0x0010_20f2, 0, 0x0010_1e46, 0, // mov o0, POSITION
    ]);
    instructions.splice(0..0, TEXTURE_T4.into_iter().chain(SAMPLER_S2));
    instructions.extend(sample_level(0x0010_00f2)); // sample_l r1, t4, s2
    #[rustfmt::skip]
    instructions.extend([
        0x0700_00a5, 0x0010_0012, 0, 0x4001, 0, 0x0010_7006, 0, // ld_raw r0.x, l(0), t0
        0x0700_0000, 0x0010_0042, 1, 0x0010_002a, 1, 0x0010_000a, 0, // add r1.z, r1.z, r0.x
        0x0800_0000, 0x0010_0042, 1, 0x0010_002a, 1, 0x0020_802a, 1, 0, // add r1.z, r1.z, cb1[0].z
        0x0500_0036, 0x0010_20f2, 1, 0x0010_0e46, 1, // mov COLOR, r1
        0x0100_003e,
    ]);
    shader(
        0x0001_0050,
        &[("POSITION", 0, 0)],
        &[("SV_Position", 1, 0), ("COLOR", 0, 1)],
        &instructions,
    )
}

fn vertex(use_constant: bool, position_name: &str, unused_output: bool) -> Vec<u8> {
    let mut instructions = Vec::new();
    if use_constant {
        instructions.extend([0x0400_0059, 0x0020_8e46, 1, 1]); // dcl_constantbuffer cb1[1]
    }
    let mut outputs = vec![("SV_Position", 1, 0), ("COLOR", 0, 1)];
    if unused_output {
        instructions.extend([0x0300_0065, 0x0010_20f2, 2]); // dcl_output o2.xyzw
        outputs.push(("UNUSED", 0, 2));
    }
    #[rustfmt::skip]
    instructions.extend([
        0x0300_005f, 0x0010_10f2, 0, // dcl_input v0.xyzw
        0x0300_005f, 0x0010_10f2, 1, // dcl_input v1.xyzw
        0x0400_0067, 0x0010_20f2, 0, 1, // dcl_output_siv o0.xyzw, position
        0x0300_0065, 0x0010_20f2, 1, // dcl_output o1.xyzw
        0x0500_0036, 0x0010_20f2, 0, 0x0010_1e46, 0, // mov o0, v0
    ]);
    if use_constant {
        // mul o1, v1, cb1[0]
        instructions.extend([
            0x0800_0038,
            0x0010_20f2,
            1,
            0x0010_1e46,
            1,
            0x0020_8e46,
            1,
            0,
        ]);
    } else {
        instructions.extend([0x0500_0036, 0x0010_20f2, 1, 0x0010_1e46, 1]); // mov o1, v1
    }
    if unused_output {
        instructions.extend([0x0500_0036, 0x0010_20f2, 2, 0x0010_1e46, 1]); // mov o2, v1
    }
    instructions.push(0x0100_003e); // ret
    shader(
        0x0001_0040,
        &[(position_name, 0, 0), ("COLOR", 0, 1)],
        &outputs,
        &instructions,
    )
}

pub fn pixel_shader() -> Vec<u8> {
    pixel(0)
}

#[allow(dead_code)]
pub fn integer_target_pixel_shader(signed: bool, value: [u32; 4]) -> Vec<u8> {
    integer_target_signature(solid_target(value), signed)
}

#[allow(dead_code)]
pub fn primitive_id_pixel_shader() -> Vec<u8> {
    #[rustfmt::skip]
    let program = [
        0x0400_0863, 0x0010_1012, 0, 7,
        0x0300_0065, 0x0010_2012, 0,
        0x0700_001e, 0x0010_2012, 0, 0x0010_100a, 0, 0x4001, 55,
        0x0100_003e,
    ];
    integer_target_signature(
        shader(
            0x50,
            &[("SV_PrimitiveID", 7, 0)],
            &[("SV_Target", 64, 0)],
            &program,
        ),
        false,
    )
}

#[allow(dead_code)]
pub fn primitive_id_geometry_shader() -> Vec<u8> {
    #[rustfmt::skip]
    let mut program = vec![
        0x0100_185d,
        0x0100_285c,
        0x0200_005e, 3,
        0x0500_0061, 0x0020_10f2, 3, 0, 1,
        0x0200_005f, 0x0000_b001,
        0x0400_0067, 0x0010_20f2, 0, 1,
        0x0400_0067, 0x0010_2012, 1, 7,
    ];
    for corner in 0..3 {
        program.extend([0x0600_0036, 0x0010_20f2, 0, 0x0020_1e46, corner, 0]);
        program.extend([0x0600_001e, 0x0010_2012, 1, 0x0000_b001, 0x4001, 42]);
        program.push(0x0100_0013);
    }
    program.extend([0x0100_0009, 0x0100_003e]);
    shader(
        0x0002_0050,
        &[("SV_Position", 1, 0)],
        &[("SV_Position", 1, 0), ("SV_PrimitiveID", 7, 1)],
        &program,
    )
}

#[allow(dead_code)]
pub fn color_target_pixel_shader(value: [f32; 4]) -> Vec<u8> {
    solid_target(value.map(f32::to_bits))
}

#[allow(dead_code)]
pub fn dual_source_pixel_shader() -> Vec<u8> {
    #[rustfmt::skip]
    let instructions = [
        0x0300_0065, 0x0010_20f2, 0, // dcl_output o0.xyzw
        0x0300_0065, 0x0010_20f2, 1, // dcl_output o1.xyzw
        0x0800_0036, 0x0010_20f2, 0, 0x0000_4002,
        1f32.to_bits(), 0.5f32.to_bits(), 0.5f32.to_bits(), 1f32.to_bits(),
        0x0800_0036, 0x0010_20f2, 1, 0x0000_4002,
        0.25f32.to_bits(), 0.5f32.to_bits(), 0.75f32.to_bits(), 0.5f32.to_bits(),
        0x0100_003e,
    ];
    shader(
        0x40,
        &[],
        &[("SV_Target", 64, 0), ("SV_Target", 64, 1)],
        &instructions,
    )
}

fn solid_target(value: [u32; 4]) -> Vec<u8> {
    let [x, y, z, w] = value;
    let instructions = [
        0x0300_0065,
        0x0010_20f2,
        0,
        0x0800_0036,
        0x0010_20f2,
        0,
        0x0000_4002,
        x,
        y,
        z,
        w,
        0x0100_003e,
    ];
    shader(0x50, &[], &[("SV_Target", 64, 0)], &instructions)
}

fn integer_target_signature(mut bytes: Vec<u8>, signed: bool) -> Vec<u8> {
    let output = u32::from_le_bytes(bytes[36..40].try_into().unwrap()) as usize;
    bytes[output + 28] = if signed { 2 } else { 1 };
    bytes
}

#[allow(dead_code)]
pub fn sample_pixel_shader(dimension: u32) -> Vec<u8> {
    #[rustfmt::skip]
    let instructions = [
        0x0300_005a, 0x0010_6000, 2, // dcl_sampler s2
        0x0400_0058 | dimension << 11, 0x0010_7000, 4, 0x5555, // dcl_resource t4
        0x0300_0065, 0x0010_20f2, 0, // dcl_output o0.xyzw
        // sample o0, l(0.5,0.5,0.5,0), t4.zyxw, s2
        0x0c00_0045, 0x0010_20f2, 0, 0x0000_4002, 0x3f00_0000, 0x3f00_0000, 0x3f00_0000, 0,
        0x0010_7c66, 4, 0x0010_6000, 2,
        0x0100_003e,
    ];
    let version = if dimension == 10 { 0x41 } else { 0x40 };
    shader(version, &[], &[("SV_Target", 0, 0)], &instructions)
}

#[allow(dead_code)]
pub fn cube_array_face_pixel_shader([x, y, z]: [f32; 3]) -> Vec<u8> {
    #[rustfmt::skip]
    let instructions = [
        0x0300_005a, 0x0010_6000, 2, // dcl_sampler s2
        0x0400_0058 | 10 << 11, 0x0010_7000, 4, 0x5555, // cube array t4
        0x0300_0065, 0x0010_20f2, 0, // dcl_output o0.xyzw
        0x0c00_0045, 0x0010_20f2, 0, 0x0000_4002, x.to_bits(), y.to_bits(), z.to_bits(), 0,
        0x0010_7e46, 4, 0x0010_6000, 2, // sample o0, l(x,y,z,0), t4, s2
        0x0100_003e,
    ];
    shader(0x41, &[], &[("SV_Target", 64, 0)], &instructions)
}

#[allow(dead_code)]
pub fn sample_level_pixel_shader(level: f32) -> Vec<u8> {
    #[rustfmt::skip]
    let instructions = [
        0x0300_005a, 0x0010_6000, 2,
        0x0400_1858, 0x0010_7000, 4, 0x5555,
        0x0300_0065, 0x0010_20f2, 0,
        0x0e00_0048, 0x0010_20f2, 0, 0x0000_4002, 0x3f00_0000, 0x3f00_0000, 0, 0,
        0x0010_7e46, 4, 0x0010_6000, 2, 0x0000_4001, level.to_bits(),
        0x0100_003e,
    ];
    shader(0x50, &[], &[("SV_Target", 64, 0)], &instructions)
}

#[allow(dead_code)]
pub fn streaming_filter_pixel_shader() -> Vec<u8> {
    #[rustfmt::skip]
    let code = [
        0x0300_1062, 0x0010_1032, 1, // dcl_input_ps linear v1.xy
        0x0300_005a, 0x0010_6000, 2, // dcl_sampler s2
        0x0400_1858, 0x0010_7000, 4, 0x5555, // dcl_resource_texture2d t4
        0x0300_0065, 0x0010_20f2, 0, // dcl_output o0.xyzw
        0x0b00_0048, 0x0010_20f2, 0, 0x0010_1e46, 1, // sample_l o0, v1, t4, s2, l(0)
        0x0010_7e46, 4, 0x0010_6000, 2, 0x0000_4001, 0,
        0x0100_003e,
    ];
    shader(0x50, &[("COLOR", 0, 1)], &[("SV_Target", 64, 0)], &code)
}

#[allow(dead_code)]
pub fn sparse_feedback_pixel_shader(u: f32, minimum_lod: f32) -> Vec<u8> {
    sparse_feedback_pixel_shader_at(3, [u, 0.5, 0.], minimum_lod)
}

#[allow(dead_code)]
pub fn sparse_feedback_pixel_shader_at(
    dimension: u32,
    [u, v, w]: [f32; 3],
    minimum_lod: f32,
) -> Vec<u8> {
    #[rustfmt::skip]
    let instructions = [
        0x0300_005a, 0x0010_6000, 2, // dcl_sampler s2
        0x0400_0058 | dimension << 11, 0x0010_7000, 4, 0x5555, // dcl_resource t4
        0x0300_0065, 0x0010_20f2, 0, // dcl_output o0.xyzw
        0x0200_0068, 2, // dcl_temps 2
        // sample_cl_s r0, r1.x, l(u,v,w,0), t4, s2, minimum_lod
        0x1000_00e6, 0x0010_00f2, 0, 0x0010_0012, 1,
        0x0000_4002, u.to_bits(), v.to_bits(), w.to_bits(), 0,
        0x0010_7e46, 4, 0x0010_6000, 2, 0x0000_4001, minimum_lod.to_bits(),
        // check_access_fully_mapped r1.x, r1.x
        0x0500_00ea, 0x0010_0012, 1, 0x0010_000a, 1,
        // movc r0.w, r1.x, l(1.0), l(0.0)
        0x0900_0037, 0x0010_0082, 0, 0x0010_000a, 1,
        0x0000_4001, 0x3f80_0000, 0x0000_4001, 0,
        // mov o0, r0
        0x0500_0036, 0x0010_20f2, 0, 0x0010_0e46, 0,
        0x0100_003e,
    ];
    shader(0x50, &[], &[("SV_Target", 64, 0)], &instructions)
}

#[allow(dead_code)]
pub fn addressed_sample_pixel_shader(u: f32, level: f32, offset: i8, gradient: bool) -> Vec<u8> {
    #[rustfmt::skip]
    let mut instructions = vec![
        0x0300_005a, 0x0010_6000, 2, // dcl_sampler s2
        0x0400_1858, 0x0010_7000, 4, 0x5555, // dcl_resource_texture2d t4
        0x0300_0065, 0x0010_20f2, 0,
        if gradient { 0x9400_0049 } else { 0x8f00_0048 },
        0x1 | ((i32::from(offset) as u32 & 0xf) << 9),
        0x0010_20f2, 0, 0x0000_4002, u.to_bits(), 0x3f00_0000, 0, 0,
        0x0010_7e46, 4, 0x0010_6000, 2,
    ];
    if gradient {
        instructions.extend([0x0000_4002, level.to_bits(), 0, 0, 0, 0x0000_4001, 0]);
    } else {
        instructions.extend([0x0000_4001, level.to_bits()]);
    }
    instructions.push(0x0100_003e);
    shader(0x50, &[], &[("SV_Target", 64, 0)], &instructions)
}

#[allow(dead_code)]
pub fn comparison_pixel_shader(
    dimension: u32,
    address: [f32; 4],
    reference: f32,
    level_zero: bool,
) -> Vec<u8> {
    let mut instructions = vec![
        0x0300_085a,
        0x0010_6000,
        2, // comparison s2
        0x0400_0058 | dimension << 11,
        0x0010_7000,
        4,
        0x5555,
        0x0300_0065,
        0x0010_20f2,
        0,
        if level_zero { 0x0e00_0047 } else { 0x0e00_0046 },
        0x0010_20f2,
        0,
        0x0000_4002,
    ];
    instructions.extend(address.map(f32::to_bits));
    instructions.extend([
        0x0010_7006,
        4,
        0x0010_6000,
        2,
        0x0000_4001,
        reference.to_bits(),
        0x0100_003e,
    ]);
    shader(0x50, &[], &[("SV_Target", 64, 0)], &instructions)
}

#[allow(dead_code)]
pub fn mixed_comparison_cube_pixel_shader() -> Vec<u8> {
    #[rustfmt::skip]
    let instructions = [
        0x0300_085a, 0x0010_6000, 2, // comparison s2
        0x0300_005a, 0x0010_6000, 3, // default s3
        0x0400_3058, 0x0010_7000, 4, 0x5555, // texture cube t4
        0x0300_0065, 0x0010_20f2, 0,
        // sample_l o0, l(1,0,0,0), t4, s3, l(0)
        0x0e00_0048, 0x0010_20f2, 0, 0x0000_4002, 0x3f80_0000, 0, 0, 0,
        0x0010_7e46, 4, 0x0010_6000, 3, 0x0000_4001, 0,
        // sample_c_lz o0.x, l(-1,0,0,0), t4.r, s2, l(0.5)
        0x0e00_0047, 0x0010_2012, 0, 0x0000_4002, 0xbf80_0000, 0, 0, 0,
        0x0010_7006, 4, 0x0010_6000, 2, 0x0000_4001, 0x3f00_0000,
        0x0100_003e,
    ];
    shader(0x50, &[], &[("SV_Target", 64, 0)], &instructions)
}

#[allow(dead_code)]
pub fn gather_pixel_shader(
    dimension: u32,
    address: [f32; 4],
    channel: u8,
    reference: Option<f32>,
    offset: Option<[i32; 2]>,
    integer: bool,
) -> Vec<u8> {
    let sampler_controls = if reference.is_some() { 0x800 } else { 0 };
    let format = if integer { 0x4444 } else { 0x5555 };
    let opcode = match (reference.is_some(), offset.is_some()) {
        (false, false) => 109,
        (true, false) => 126,
        (false, true) => 127,
        (true, true) => 128,
    };
    let length = 12 + 2 * u32::from(reference.is_some()) + 5 * u32::from(offset.is_some());
    let selection = u32::from(channel) * 0x550;
    let mut instructions = vec![
        0x0300_005a | sampler_controls,
        0x0010_6000,
        2,
        0x0400_0058 | dimension << 11,
        0x0010_7000,
        4,
        format,
        0x0300_0065,
        0x0010_20f2,
        0,
        opcode | (length << 24),
        0x0010_20f2,
        0,
        0x0000_4002,
    ];
    instructions.extend(address.map(f32::to_bits));
    if let Some([x, y]) = offset {
        instructions.extend([0x0000_4002, x as u32, y as u32, 0, 0]);
    }
    instructions.extend([0x0010_7e46, 4, 0x0010_6006 | selection, 2]);
    if let Some(reference) = reference {
        instructions.extend([0x0000_4001, reference.to_bits()]);
    }
    instructions.push(0x0100_003e);
    let code = shader(0x50, &[], &[("SV_Target", 64, 0)], &instructions);
    if integer {
        integer_target_signature(code, false)
    } else {
        code
    }
}

#[allow(dead_code)]
pub fn system_value_pixel_shader(semantic: &'static str, system: u32, expected: u32) -> Vec<u8> {
    system_value_pixel_shader_at(semantic, system, 0, expected)
}

#[allow(dead_code)]
pub fn system_value_pixel_shader_at(
    semantic: &'static str,
    system: u32,
    register: u32,
    expected: u32,
) -> Vec<u8> {
    let declaration = if matches!(system, 4 | 5) {
        0x0400_0864
    } else {
        0x0400_0863
    };
    #[rustfmt::skip]
    let instructions = [
        declaration, 0x0010_1012, register, system,
        0x0300_0065, 0x0010_20f2, 0,
        0x0200_0068, 1,
        0x0700_0020, 0x0010_0012, 0, 0x0010_100a, register, 0x0000_4001, expected,
        0x0f00_0037, 0x0010_20f2, 0, 0x0010_000a, 0,
        0x0000_4002, 0, 0x3f80_0000, 0, 0x3f80_0000,
        0x0000_4002, 0x3f80_0000, 0, 0, 0x3f80_0000,
        0x0100_003e,
    ];
    shader(
        0x50,
        &[(semantic, system, register)],
        &[("SV_Target", 64, 0)],
        &instructions,
    )
}

#[allow(dead_code)]
pub fn position_depth_pixel_shader() -> Vec<u8> {
    #[rustfmt::skip]
    let instructions = [
        0x0400_2064, 0x0010_1042, 0, 1,
        0x0300_0065, 0x0010_20f2, 0,
        0x0800_0036, 0x0010_20f2, 0, 0x0000_4002, 0, 0, 0, 0x3f80_0000,
        0x0500_0036, 0x0010_2012, 0, 0x0010_102a, 0,
        0x0100_003e,
    ];
    shader(
        0x50,
        &[("SV_Position", 1, 0)],
        &[("SV_Target", 64, 0)],
        &instructions,
    )
}

#[allow(dead_code)]
pub fn derivative_pixel_shader(version: u32, x: u32, y: u32) -> Vec<u8> {
    #[rustfmt::skip]
    let instructions = [
        0x0400_2064, 0x0010_1032, 0, 1, // dcl_input_ps_siv v0.xy, position
        0x0300_0065, 0x0010_20f2, 0,
        0x0500_0000 | x, 0x0010_2012, 0, 0x0010_1006, 0,
        0x0500_0000 | y, 0x0010_2022, 0, 0x0010_1556, 0,
        0x0800_0036, 0x0010_20c2, 0, 0x0000_4002, 0, 0, 0, 0x3f80_0000,
        0x0100_003e,
    ];
    shader(
        version,
        &[("SV_Position", 1, 0)],
        &[("SV_Target", 64, 0)],
        &instructions,
    )
}

#[allow(dead_code)]
pub fn switch_derivative_pixel_shader() -> Vec<u8> {
    #[rustfmt::skip]
    let instructions = [
        0x0200_0068, 2,
        0x0400_2064, 0x0010_1012, 0, 1, // dcl_input_ps_siv v0.x, position
        0x0300_0065, 0x0010_20f2, 0,
        0x0500_001c, 0x0010_0012, 0, 0x0010_1006, 0, // ftou r0.x, v0.x
        0x0300_004c, 0x0010_0006, 0, // switch r0.x
        0x0300_0006, 0x4001, 0,
        0x0500_0036, 0x0010_0012, 1, 0x4001, 0x3e00_0000, // mov r1.x, 0.125
        0x0100_0002,
        0x0300_0006, 0x4001, 1,
        0x0500_0036, 0x0010_0012, 1, 0x4001, 0x3e80_0000,
        0x0100_0002,
        0x0300_0006, 0x4001, 2,
        0x0100_000a, // default shares case 2
        0x0500_0036, 0x0010_0012, 1, 0x4001, 0x3f40_0000,
        0x0100_0002,
        0x0100_0017,
        0x0500_0036, 0x0010_2012, 0, 0x0010_0006, 1,
        0x0500_007b, 0x0010_2042, 0, 0x0010_0006, 1, // deriv_rtx_fine o0.z, r1.x
        0x0800_0036, 0x0010_20a2, 0, 0x4002, 0, 0, 0, 0x3f80_0000,
        0x0100_003e,
    ];
    shader(
        0x50,
        &[("SV_Position", 1, 0)],
        &[("SV_Target", 64, 0)],
        &instructions,
    )
}

#[allow(dead_code)]
pub fn early_return_pixel_shader() -> Vec<u8> {
    #[rustfmt::skip]
    let instructions = [
        0x0200_0068, 1,
        0x0400_2064, 0x0010_1032, 0, 1, // dcl_input_ps_siv v0.xy, position
        0x0300_0065, 0x0010_20f2, 0,
        0x0500_001c, 0x0010_0012, 0, 0x0010_1006, 0, // ftou r0.x, v0.x
        0x0500_007d, 0x0010_2042, 0, 0x0010_1556, 0, // deriv_rty_fine o0.z, v0.y
        0x0800_0036, 0x0010_20b2, 0, 0x4002, 0x3e80_0000, 0, 0, 0x3f80_0000,
        0x0100_0030, // loop
        0x0300_004c, 0x0010_0006, 0, // switch r0.x
        0x0300_0006, 0x4001, 0,
        0x0300_003f, 0x4001, 0, // retc_z l(0)
        0x0100_0002,
        0x0300_0006, 0x4001, 1,
        0x0100_003e, // ret
        0x0100_000a, // default
        0x0100_0002,
        0x0100_0017,
        0x0100_0002,
        0x0100_0016, // endloop
        0x0500_0036, 0x0010_2012, 0, 0x4001, 0x3f40_0000,
        0x0100_003e,
    ];
    shader(
        0x50,
        &[("SV_Position", 1, 0)],
        &[("SV_Target", 64, 0)],
        &instructions,
    )
}

#[allow(dead_code)]
pub fn centroid_position_pixel_shader() -> Vec<u8> {
    #[rustfmt::skip]
    let code = [
        0x0400_2864, 0x0010_1012, 0, 1, // dcl_input_ps_siv linear_noperspective_centroid v0.x, position
        0x0300_0065, 0x0010_20f2, 0,
        0x0500_0036, 0x0010_2012, 0, 0x0010_1006, 0,
        0x0800_0036, 0x0010_20e2, 0, 0x0000_4002, 0, 0, 0, 0x3f80_0000,
        0x0100_003e,
    ];
    shader(
        0x50,
        &[("SV_Position", 1, 0)],
        &[("SV_Target", 64, 0)],
        &code,
    )
}

#[allow(dead_code)]
pub fn centroid_derivative_pixel_shader() -> Vec<u8> {
    #[rustfmt::skip]
    let code = [
        0x0300_2862, 0x0010_1012, 1, // dcl_input_ps linear_noperspective_centroid v1.x
        0x0300_0065, 0x0010_20f2, 0,
        0x0500_007b, 0x0010_2012, 0, 0x0010_1006, 1, // deriv_rtx_fine o0.x, v1.x
        0x0800_0036, 0x0010_20e2, 0, 0x0000_4002, 0, 0, 0, 0x3f80_0000,
        0x0100_003e,
    ];
    shader(0x50, &[("COLOR", 0, 1)], &[("SV_Target", 64, 0)], &code)
}

#[allow(dead_code)]
pub fn varying_mip_pixel_shader(bias: bool) -> Vec<u8> {
    #[rustfmt::skip]
    let mut instructions = vec![
        0x0200_0068, 1, // dcl_temps 1
        0x0300_005a, 0x0010_6000, 2,
        0x0400_1858, 0x0010_7000, 4, 0x5555,
        0x0400_2064, 0x0010_1032, 0, 1, // dcl_input_ps_siv v0.xy, position
        0x0300_0065, 0x0010_20f2, 0,
        0x0700_0038, 0x0010_0032, 0, 0x0010_1e46, 0, 0x0000_4001, 0x3e80_0000,
        if bias { 0x0b00_004a } else { 0x0900_0045 },
        0x0010_20f2, 0, 0x0010_0e46, 0, 0x0010_7e46, 4, 0x0010_6000, 2,
    ];
    if bias {
        instructions.extend([0x0000_4001, 0x3f80_0000]);
    }
    instructions.push(0x0100_003e);
    shader(
        0x50,
        &[("SV_Position", 1, 0)],
        &[("SV_Target", 64, 0)],
        &instructions,
    )
}

#[allow(dead_code)]
pub fn conservative_depth_pixel_shader(greater_equal: bool) -> Vec<u8> {
    let (reg, semantic, name, depth) = if greater_equal {
        (38, 67, "SV_DepthGreaterEqual", 0.75_f32)
    } else {
        (39, 68, "SV_DepthLessEqual", 0.25_f32)
    };
    let scalar = (reg << 12) | 1;
    shader(
        0x50,
        &[],
        &[(name, semantic, u32::MAX)],
        &[
            0x0200_0065,
            scalar,
            0x0400_0036,
            scalar,
            0x0000_4001,
            depth.to_bits(),
            0x0100_003e,
        ],
    )
}

#[allow(dead_code)]
pub fn coverage_input_pixel_shader(expected: u32, per_sample: bool) -> Vec<u8> {
    let mut inputs = vec![("SV_Coverage", 66, u32::MAX)];
    let mut program = vec![0x0200_0062, 0x0002_3001];
    if per_sample {
        inputs.push(("SV_SampleIndex", 10, 0));
        program.extend([0x0400_0863, 0x0010_1012, 0, 10]);
    }
    #[rustfmt::skip]
    program.extend([
        0x0300_0065, 0x0010_20f2, 0,
        0x0200_0068, 1,
        0x0600_0020, 0x0010_0012, 0, 0x0002_3001, 0x0000_4001, expected,
        0x0f00_0037, 0x0010_20f2, 0, 0x0010_000a, 0,
        0x0000_4002, 0, 0x3f80_0000, 0, 0x3f80_0000,
        0x0000_4002, 0x3f80_0000, 0, 0, 0x3f80_0000,
        0x0100_003e,
    ]);
    shader(0x50, &inputs, &[("SV_Target", 64, 0)], &program)
}

#[allow(dead_code)]
pub fn coverage_uav_pixel_shader() -> Vec<u8> {
    #[rustfmt::skip]
    let instructions = [
        0x0200_0062, 0x0002_3001, // dcl_input_ps vCoverage
        0x0300_009d, 0x0011_e000, 0, // dcl_uav_raw u0
        0x0600_00a6, 0x0011_e012, 0, 0x4001, 0, 0x0002_3001, // store_raw u0.x, 0, vCoverage
        0x0100_003e,
    ];
    shader(0x50, &[("SV_Coverage", 66, u32::MAX)], &[], &instructions)
}

#[allow(dead_code)]
pub fn coverage_output_pixel_shader(mask: u32) -> Vec<u8> {
    #[rustfmt::skip]
    let instructions = [
        0x0300_0065, 0x0010_20f2, 0,
        0x0200_0065, 0x0000_f001,
        0x0800_0036, 0x0010_20f2, 0, 0x0000_4002, 0, 0x3f80_0000, 0, 0,
        0x0400_0036, 0x0000_f001, 0x0000_4001, mask,
        0x0100_003e,
    ];
    shader(
        0x50,
        &[],
        &[("SV_Target", 64, 0), ("SV_Coverage", 66, u32::MAX)],
        &instructions,
    )
}

#[allow(dead_code)]
pub fn routed_vertex_shader(layer: u32, viewport: u32) -> Vec<u8> {
    vertex_raster_routes(Some(layer), viewport)
}

#[allow(dead_code)]
pub fn routed_vertex_shader_with_color_layer() -> Vec<u8> {
    vertex_raster_routes(None, 0)
}

fn vertex_raster_routes(layer: Option<u32>, viewport: u32) -> Vec<u8> {
    let (layer_op, operand, operand_index) = layer.map_or(
        (0x0500_001c, 0x0010_100a, 1), // ftou o2.x, v1.x
        |layer| (0x0500_0036, 0x4001, layer),
    );
    #[rustfmt::skip]
    let instructions = [
        0x0300_005f, 0x0010_10f2, 0,
        0x0300_005f, 0x0010_10f2, 1,
        0x0400_0067, 0x0010_20f2, 0, 1,
        0x0300_0065, 0x0010_20f2, 1,
        0x0400_0067, 0x0010_2012, 2, 4,
        0x0400_0067, 0x0010_2012, 3, 5,
        0x0500_0036, 0x0010_20f2, 0, 0x0010_1e46, 0,
        0x0500_0036, 0x0010_20f2, 1, 0x0010_1e46, 1,
        layer_op, 0x0010_2012, 2, operand, operand_index,
        0x0500_0036, 0x0010_2012, 3, 0x4001, viewport,
        0x0100_003e,
    ];
    shader(
        0x0001_0050,
        &[("POSITION", 0, 0), ("COLOR", 0, 1)],
        &[
            ("SV_Position", 1, 0),
            ("COLOR", 0, 1),
            ("SV_RenderTargetArrayIndex", 4, 2),
            ("SV_ViewportArrayIndex", 5, 3),
        ],
        &instructions,
    )
}

#[allow(dead_code)]
pub fn routed_domain_shaders(layer: u32, viewport: u32) -> (Vec<u8>, Vec<u8>) {
    triangle_tessellation_program(
        1.,
        None,
        false,
        false,
        false,
        None,
        DomainOutput::Routing { layer, viewport },
    )
}

#[allow(dead_code)]
pub fn inner_coverage_pixel_shader() -> Vec<u8> {
    #[rustfmt::skip]
    let instructions = [
        0x0200_0062, 0x0002_a001, // dcl_input_ps vInnerCoverage
        0x0300_0065, 0x0010_20f2, 0,
        0x0800_0036, 0x0010_20f2, 0, 0x4002, 0, 0x3f80_0000, 0, 0x3f80_0000,
        0x0400_0056, 0x0010_2012, 0, 0x0002_a001, // utof o0.x, vInnerCoverage
        0x0100_003e,
    ];
    shader(
        0x50,
        &[("SV_InnerCoverage", 70, u32::MAX)],
        &[("SV_Target", 64, 0)],
        &instructions,
    )
}

#[allow(dead_code)]
pub fn stencil_reference_pixel_shader(per_sample: bool, early: bool) -> Vec<u8> {
    let stencil = 0x0002_9001;
    let mut inputs = Vec::new();
    let mut instructions = Vec::new();
    if early {
        instructions.push(0x0100_206a);
    }
    if per_sample {
        inputs.push(("SV_SampleIndex", 10, 0));
        instructions.extend([0x0400_0863, 0x0010_1012, 0, 10]);
    }
    #[rustfmt::skip]
    instructions.extend([
        0x0300_0065, 0x0010_20f2, 0,
        0x0200_0065, stencil,
        0x0800_0036, 0x0010_20f2, 0, 0x4002, 0x3f80_0000, 0, 0, 0x3f80_0000,
    ]);
    let (operand, value) = if per_sample {
        (0x0010_100a, 0)
    } else {
        (0x4001, 0x103)
    };
    instructions.extend([0x0400_0036, stencil, operand, value, 0x0100_003e]);
    shader(
        0x50,
        &inputs,
        &[("SV_Target", 64, 0), ("SV_StencilRef", 69, u32::MAX)],
        &instructions,
    )
}

#[allow(dead_code)]
pub fn array_texture_load_shader(dimension: u32) -> Vec<u8> {
    #[rustfmt::skip]
    let instructions = [
        0x0400_0058 | dimension << 11, 0x0010_7000, 4, 0x5555, // dcl_resource t4
        0x0300_0065, 0x0010_20f2, 0, // dcl_output o0
        // ld_aoffimmi(-1, 0, 0) o0, l(1, 0, 1, 0), t4
        0x8d00_002d, 0x8000_1e01, 0x8000_0002 | dimension << 6, 0x0015_5543,
        0x0010_20f2, 0, 0x0000_4002, 1, 0, 1, 0, 0x0010_7e46, 4,
        0x0100_003e,
    ];
    shader(0x50, &[], &[("SV_Target", 64, 0)], &instructions)
}

#[allow(dead_code)]
pub fn volume_mip_load_shader(layer: u32, mip: u32) -> Vec<u8> {
    #[rustfmt::skip]
    let instructions = [
        0x0400_2858, 0x0010_7000, 4, 0x5555, // dcl_resource_texture3d t4
        0x0300_0065, 0x0010_20f2, 0, // dcl_output o0
        0x0a00_002d, 0x0010_20f2, 0, 0x0000_4002, 0, 0, layer, mip, 0x0010_7e46, 4,
        0x0100_003e,
    ];
    shader(0x50, &[], &[("SV_Target", 64, 0)], &instructions)
}

#[allow(dead_code)]
pub fn multisample_texture_load_shader(samples: u32, sample: u32) -> Vec<u8> {
    multisample_texture_load_at(samples, sample, [0, 0])
}

#[allow(dead_code)]
pub fn multisample_texture_load_at(samples: u32, sample: u32, xy: [u32; 2]) -> Vec<u8> {
    multisample_texture_load(samples, sample, xy, None)
}

#[allow(dead_code)]
pub fn multisample_array_load_shader(samples: u32, layer: u32, sample: u32) -> Vec<u8> {
    #[rustfmt::skip]
    let instructions = [
        0x0400_4858 | samples << 16, 0x0010_7000, 4, 0x5555, // dcl_resource_texture2dmsarray t4
        0x0300_0065, 0x0010_20f2, 0,
        0x0c00_002e, 0x0010_20f2, 0, 0x0000_4002, 0, 0, layer, 0, // ld_ms o0, l(0,0,layer,0), t4, sample
        0x0010_7e46, 4, 0x0000_4001, sample,
        0x0100_003e,
    ];
    shader(0x50, &[], &[("SV_Target", 64, 0)], &instructions)
}

#[allow(dead_code)]
pub fn integer_multisample_load_shader(samples: u32, sample: u32, signed: bool) -> Vec<u8> {
    integer_target_signature(
        multisample_texture_load(samples, sample, [0, 0], Some(signed)),
        signed,
    )
}

fn multisample_texture_load(
    samples: u32,
    sample: u32,
    [x, y]: [u32; 2],
    signed: Option<bool>,
) -> Vec<u8> {
    let component = signed.map_or(0x5555, |signed| if signed { 0x3333 } else { 0x4444 });
    #[rustfmt::skip]
    let instructions = [
        0x0400_2058 | samples << 16, 0x0010_7000, 4, component, // dcl_resource_texture2dms t4
        0x0300_0065, 0x0010_20f2, 0, // dcl_output o0
        0x0c00_002e, 0x0010_20f2, 0, 0x0000_4002, x, y, 0, 0, // ld_ms o0, l(x,y,0,0), t4, sample
        0x0010_7e46, 4, 0x0000_4001, sample,
        0x0100_003e,
    ];
    shader(0x50, &[], &[("SV_Target", 64, 0)], &instructions)
}

#[allow(dead_code)]
pub fn sample_bias_pixel_shader() -> Vec<u8> {
    #[rustfmt::skip]
    let instructions = [
        0x0300_005a, 0x0010_6000, 2, // dcl_sampler s2
        0x0400_1858, 0x0010_7000, 4, 0x5555, // dcl_resource_texture2d t4
        0x0300_0065, 0x0010_20f2, 0, // dcl_output o0.xyzw
        // sample_b o0, l(0.5,0.5,0,0), t4, s2, l(1.0)
        0x0e00_004a, 0x0010_20f2, 0, 0x0000_4002, 0x3f00_0000, 0x3f00_0000, 0, 0,
        0x0010_7e46, 4, 0x0010_6000, 2, 0x0000_4001, 0x3f80_0000,
        0x0100_003e,
    ];
    shader(0x40, &[], &[("SV_Target", 0, 0)], &instructions)
}

#[allow(dead_code)]
pub fn explicit_texture_vertex_shader(gradient: bool) -> Vec<u8> {
    let sample = if gradient { 0x1000_0049 } else { 0x0e00_0048 };
    #[rustfmt::skip]
    let mut instructions = vec![
        0x0300_005a, 0x0010_6000, 2, // dcl_sampler s2
        0x0400_4058, 0x0010_7000, 4, 0x5555, // dcl_resource_texture2darray t4
        0x0300_005f, 0x0010_10f2, 0, // dcl_input v0
        0x0400_0067, 0x0010_20f2, 0, 1, // dcl_output_siv o0, position
        0x0300_0065, 0x0010_20f2, 1, // dcl_output o1
        0x0500_0036, 0x0010_20f2, 0, 0x0010_1e46, 0, // mov o0, v0
        sample, 0x0010_20f2, 1, 0x0000_4002, 0x3f00_0000, 0x3f00_0000, 0, 0,
        0x0010_7e46, 4, 0x0010_6000, 2, 0x0000_4001, 0x3f80_0000,
    ];
    if gradient {
        // sample_d o1, l(0.5,0.5,0,0), t4, s2, l(1.0), l(0.125)
        instructions.extend([0x0000_4001, 0x3e00_0000]);
    }
    instructions.push(0x0100_003e);
    shader(
        0x0001_0050,
        &[("POSITION", 0, 0)],
        &[("SV_Position", 1, 0), ("COLOR", 0, 1)],
        &instructions,
    )
}

#[allow(dead_code)]
pub fn conditional_sample_pixel_shader(temporary_coordinates: bool) -> Vec<u8> {
    #[rustfmt::skip]
    let mut instructions = vec![
        0x0300_005a, 0x0010_6000, 2, // dcl_sampler s2
        0x0400_1858, 0x0010_7000, 4, 0x5555, // dcl_resource_texture2d t4
        0x0300_1062, 0x0010_10f2, 1, // dcl_input_ps linear v1
        0x0300_0065, 0x0010_20f2, 0, // dcl_output o0
    ];
    let (coordinate, slot) = if temporary_coordinates {
        instructions.extend([0x0200_0068, 1, 0x0500_0036, 0x0010_00f2, 0, 0x0010_1e46, 1]);
        (0x0010_0e46, 0)
    } else {
        (0x0010_1e46, 1)
    };
    #[rustfmt::skip]
    instructions.extend([
        0x0304_001f, 0x0010_100a, 1, // if_nz v1.x
        0x0900_0045, 0x0010_20f2, 0, coordinate, slot, 0x0010_7e46, 4, 0x0010_6000, 2,
        0x0100_0012, // else
        0x0500_0036, 0x0010_20f2, 0, 0x0000_4001, 0, // mov o0,l(0)
        0x0100_0015, // endif
        0x0100_003e,
    ]);
    shader(
        0x40,
        &[("COLOR", 0, 1)],
        &[("SV_Target", 0, 0)],
        &instructions,
    )
}

#[allow(dead_code)]
pub fn load_pixel_shader(dimension: u32, address: [u32; 4]) -> Vec<u8> {
    load_shader(dimension, address, 4, false)
}

#[allow(dead_code)]
pub fn check_integer_texture_shader(signed: bool, expected: [u32; 4]) -> Vec<u8> {
    let [x, y, z, w] = expected;
    let resource_type = if signed { 0x3333 } else { 0x4444 };
    #[rustfmt::skip]
    let instructions = [
        0x0400_1858, 0x0010_7000, 4, resource_type, // dcl_resource Texture2D t4
        0x0300_0065, 0x0010_20f2, 0, // dcl_output o0.xyzw
        0x0200_0068, 1, // dcl_temps 1
        // ld r0, l(0,0,0,0), t4.xyzw
        0x0a00_002d, 0x0010_00f2, 0, 0x0000_4002, 0, 0, 0, 0, 0x0010_7e46, 4,
        // ieq r0, r0, l(x,y,z,w)
        0x0a00_0020, 0x0010_00f2, 0, 0x0010_0e46, 0, 0x0000_4002, x, y, z, w,
        // movc o0, r0, l(1,1,1,1), l(0,0,0,1)
        0x0f00_0037, 0x0010_20f2, 0, 0x0010_0e46, 0,
        0x0000_4002, 0x3f800000, 0x3f800000, 0x3f800000, 0x3f800000,
        0x0000_4002, 0, 0, 0, 0x3f800000,
        0x0100_003e,
    ];
    shader(0x40, &[], &[("SV_Target", 0, 0)], &instructions)
}

#[allow(dead_code)]
pub fn load_vertex_shader(slot: u32) -> Vec<u8> {
    load_shader(3, [0; 4], slot, true)
}

#[allow(dead_code)]
pub fn streamed_vertex_buffer_shader(packed: bool) -> Vec<u8> {
    let mut instructions = vec![0x0400_0067, 0x0010_20f2, 0, 1, 0x0300_0065, 0x0010_20f2, 1];
    if packed {
        instructions.extend(wide_raw_buffers());
        instructions.extend([0x0200_0068, 2]);
        instructions.extend(sum_raw_buffer_lane(0));
    } else {
        instructions.extend(RAW_T4);
    }
    instructions.extend([
        0x0800_0036,
        0x0010_20f2,
        0,
        0x4002,
        0,
        0,
        0x3f00_0000,
        0x3f80_0000,
        0x0800_0036,
        0x0010_20f2,
        1,
        0x4002,
        0,
        0x3f80_0000,
        0,
        0x3f80_0000,
    ]);
    if packed {
        instructions.extend(constant_to_color(0));
    } else {
        instructions.extend(raw_load(0x0010_2012, 1, 0));
    }
    instructions.push(0x0100_003e);
    shader(
        0x0001_0050,
        &[],
        &[("SV_Position", 1, 0), ("COLOR", 0, 1)],
        &instructions,
    )
}

#[allow(dead_code)]
pub fn raw_buffer_position_vertex_shader() -> Vec<u8> {
    #[rustfmt::skip]
    let code = [
        0x0300_00a1, 0x0010_7000, 4, // dcl_resource_raw t4
        0x0400_0067, 0x0010_20f2, 0, 1, // SV_Position
        0x0700_00a5, 0x0010_20f2, 0, 0x4001, 0, 0x0010_7e46, 4, // ld_raw o0, l(0), t4
        0x0100_003e,
    ];
    shader(0x0001_0050, &[], &[("SV_Position", 1, 0)], &code)
}

fn load_shader(dimension: u32, address: [u32; 4], slot: u32, vertex: bool) -> Vec<u8> {
    let [x, y, z, mip] = address;
    let mut instructions = vec![0x0400_0058 | dimension << 11, 0x0010_7000, slot, 0x5555];
    let (version, output) = if vertex {
        instructions.extend([0x0400_0067, 0x0010_20f2, 0, 1]);
        (0x0001_0040, ("SV_Position", 1, 0))
    } else {
        instructions.extend([0x0300_0065, 0x0010_20f2, 0]);
        (0x40, ("SV_Target", 0, 0))
    };
    #[rustfmt::skip]
    instructions.extend([
        // ld o0, l(x,y,z,mip), t[slot].zyxw
        0x0a00_002d, 0x0010_20f2, 0, 0x0000_4002, x, y, z, mip, 0x0010_7c66, slot,
        0x0100_003e,
    ]);
    shader(version, &[], &[output], &instructions)
}

#[allow(dead_code)]
pub fn conditional_pixel_shader() -> Vec<u8> {
    #[rustfmt::skip]
    let instructions = [
        0x0300_0065, 0x0010_20f2, 0, // dcl_output o0.xyzw
        0x0200_0068, 1, // dcl_temps 1
        // lt r0, l(NaN,-0,-denorm,-0.5), l(1,0,0,0)
        0x0d00_0031, 0x0010_00f2, 0, 0x0000_4002, 0x7fc0_0000, 0x8000_0000, 0x8000_0001, 0xbf00_0000,
        0x0000_4002, 0x3f80_0000, 0, 0, 0,
        // movc o0, r0, l(0.75), l(0.125,0.25,0.5,1)
        0x0c00_0037, 0x0010_20f2, 0, 0x0010_0e46, 0, 0x0000_4001, 0x3f40_0000,
        0x0000_4002, 0x3e00_0000, 0x3e80_0000, 0x3f00_0000, 0x3f80_0000,
        0x0100_003e,
    ];
    shader(0x40, &[], &[("SV_Target", 0, 0)], &instructions)
}

#[allow(dead_code)]
pub fn sincos_pixel_shader(keep_sine: bool) -> Vec<u8> {
    #[rustfmt::skip]
    let mut instructions = vec![
        0x0300_0065, 0x0010_20f2, 0, // dcl_output o0.xyzw
        0x0200_0068, 1, // dcl_temps 1
        0x0500_0036, 0x0010_00f2, 0, 0x0000_4001, 0x3f80_0000, // mov r0, l(1)
    ];
    if keep_sine {
        // sincos r0.x, o0.y, r0.x (the value must be captured before either write)
        instructions.extend([0x0700_004d, 0x0010_0012, 0, 0x0010_2022, 0, 0x0010_000a, 0]);
    } else {
        instructions.extend([0x0600_004d, 0x0000_d000, 0x0010_2022, 0, 0x0010_000a, 0]);
    }
    instructions.extend([0x0500_0036, 0x0010_20d2, 0, 0x0010_0e46, 0, 0x0100_003e]);
    shader(0x40, &[], &[("SV_Target", 0, 0)], &instructions)
}

#[allow(dead_code)]
pub fn branching_pixel_shader() -> Vec<u8> {
    #[rustfmt::skip]
    let instructions = [
        0x0300_1062, 0x0010_10f2, 1, // dcl_input_ps linear v1
        0x0300_0065, 0x0010_20f2, 0, // dcl_output o0
        0x0200_0068, 1, // dcl_temps 1
        0x0304_001f, 0x0010_100a, 1, // if_nz v1.x
        0x0800_0036, 0x0010_00f2, 0, 0x0000_4002, 0x3e80_0000, 0, 0, 0x3f80_0000,
        0x0100_0012, // else
        0x0800_0036, 0x0010_00f2, 0, 0x0000_4002, 0, 0x3f00_0000, 0, 0x3f80_0000,
        0x0100_0015, // endif
        0x0300_000d, 0x0010_103a, 1, // discard_z v1.w
        0x0500_0036, 0x0010_20f2, 0, 0x0010_0e46, 0, // mov o0, r0
        0x0100_003e,
    ];
    shader(
        0x40,
        &[("COLOR", 0, 1)],
        &[("SV_Target", 0, 0)],
        &instructions,
    )
}

#[allow(dead_code)]
pub fn constant_pixel_shader() -> Vec<u8> {
    pixel(1)
}

#[allow(dead_code)]
pub fn full_constant_shader(pixel: bool, uavs: u32) -> Vec<u8> {
    constant_shader_resources(pixel, uavs, &[], None)
}

#[allow(dead_code)]
pub fn constant_shader_typed_dimensions(count: u32) -> Vec<u8> {
    constant_shader_resources(true, 0, &[], Some(TypedUavs::Dimensions(count)))
}

#[allow(dead_code)]
pub fn constant_shader_typed_atomics(first: u32, count: u32) -> Vec<u8> {
    constant_shader_resources(true, 0, &[], Some(TypedUavs::Atomics { first, count }))
}

#[allow(dead_code)]
pub fn constant_shader_paged_pixel_atomics() -> Vec<u8> {
    constant_shader_resources(
        true,
        0,
        &[0, 1],
        Some(TypedUavs::Atomics { first: 1, count: 7 }),
    )
}

#[allow(dead_code)]
pub const VERTEX_CAPTURE_SRVS: [u32; 7] = [0, 1, 2, 3, 5, 6, 127];

#[allow(dead_code)]
pub fn vertex_capture_resource_shader(slots: &[u32]) -> Vec<u8> {
    constant_shader_resources(false, 0, slots, None)
}

enum TypedUavs {
    Dimensions(u32),
    Atomics { first: u32, count: u32 },
}

fn constant_shader_resources(
    pixel: bool,
    uavs: u32,
    buffers: &[u32],
    typed: Option<TypedUavs>,
) -> Vec<u8> {
    let (dimensions, atomics) = match typed {
        None => (0, 0..0),
        Some(TypedUavs::Dimensions(count)) => (count, 0..0),
        Some(TypedUavs::Atomics { first, count }) => (0, first..first + count),
    };
    let mut code = Vec::new();
    for slot in 0..14 {
        code.extend([
            0x0400_0059,
            0x0020_8e46,
            slot,
            if slot == 13 { 2 } else { 1 },
        ]);
    }
    for slot in 1..=uavs {
        code.extend([0x0300_009d, 0x0011_e000, slot]);
    }
    for slot in (uavs + 1..=uavs + dimensions).chain(atomics.clone()) {
        code.extend([0x0400_189c, 0x0011_e000, slot, 0x4444]); // RWTexture2D<uint>
    }
    if dimensions != 0 {
        code.extend([0x0400_1858, 0x0010_7000, 127, 0x5555]); // Texture2D<float> t127
    }
    for &slot in buffers {
        if slot == 5 {
            code.extend([0x0400_00a2, 0x0010_7000, slot, 8]); // StructuredBuffer<float2>
        } else {
            code.extend([0x0300_00a1, 0x0010_7000, slot]); // ByteAddressBuffer
        }
    }
    if pixel {
        code.extend([0x0300_1062, 0x0010_10f2, 1, 0x0300_0065, 0x0010_20f2, 0]);
    } else {
        code.extend([
            0x0300_005f,
            0x0010_10f2,
            0,
            0x0400_0067,
            0x0010_20f2,
            0,
            1,
            0x0300_0065,
            0x0010_20f2,
            1,
        ]);
    }
    code.extend([
        0x0200_0068,
        if buffers.is_empty() && dimensions == 0 && atomics.is_empty() {
            1
        } else {
            2
        },
        0x0500_0036,
        0x0010_00f2,
        0,
        0x4001,
        0,
    ]);
    for slot in 0..14 {
        code.extend([
            0x0800_0000,
            0x0010_00f2,
            0,
            0x0010_0e46,
            0,
            0x0020_8e46,
            slot,
            0,
        ]);
    }
    code.extend([
        0x0800_0000,
        0x0010_00f2,
        0,
        0x0010_0e46,
        0,
        0x0020_8e46,
        13,
        1,
    ]);
    for &slot in buffers {
        if slot == 5 {
            // ld_structured r1.y, l(0), l(4), t5.x
            code.extend([
                0x0900_00a7,
                0x0010_0022,
                1,
                0x4001,
                0,
                0x4001,
                4,
                0x0010_7006,
                slot,
            ]);
        } else {
            // Read past a one-word view at t6 while its backing allocation holds another word.
            code.extend([
                0x0700_00a5,
                0x0010_0022,
                1,
                0x4001,
                if slot == 6 { 4 } else { 0 },
                0x0010_7006,
                slot,
            ]);
        }
        code.extend([0x0700_0000, 0x0010_0022, 0, 0x0010_0e46, 0, 0x0010_0e46, 1]); // add r0.y, r0, r1
    }
    for slot in 1..=uavs {
        code.extend([0x0700_00a6, 0x0011_e012, slot, 0x4001, 0, 0x4001, slot]);
    }
    for slot in uavs + 1..=uavs + dimensions {
        code.extend([0x0700_003d, 0x0010_0042, 1, 0x4001, 0, 0x0011_e006, slot]);
        code.extend([
            0x0900_0032,
            0x0010_0042,
            0,
            0x0010_0e46,
            1,
            0x4001,
            0.125f32.to_bits(),
            0x0010_0e46,
            0,
        ]);
    }
    for slot in atomics {
        // imm_atomic_iadd r1.x, u_slot, l(0,0,0,0), l(slot + 1)
        #[rustfmt::skip]
        code.extend([0x0c00_00b4, 0x0010_0012, 1, 0x0011_e000, slot, 0x4002, 0, 0, 0, 0, 0x4001, slot + 1]);
    }
    if dimensions != 0 {
        // ld r1.z, l(0,0,0,0), t127.xxxx; add r0.z, r0, r1
        code.extend([
            0x0a00_002d,
            0x0010_0042,
            1,
            0x4002,
            0,
            0,
            0,
            0,
            0x0010_7006,
            127,
        ]);
        code.extend([0x0700_0000, 0x0010_0042, 0, 0x0010_0e46, 0, 0x0010_0e46, 1]);
    }
    let output = u32::from(!pixel);
    code.extend([0x0500_0036, 0x0010_20f2, output, 0x0010_0e46, 0]);
    code.extend([0x0500_0036, 0x0010_2082, output, 0x4001, 0x3f80_0000]);
    if pixel {
        if buffers.is_empty() {
            code.extend([0x0500_0036, 0x0010_2022, 0, 0x0010_1556, 1]);
        }
        code.push(0x0100_003e);
        shader(0x50, &[("COLOR", 0, 1)], &[("SV_Target", 64, 0)], &code)
    } else {
        code.extend([0x0500_0036, 0x0010_20f2, 0, 0x0010_1e46, 0, 0x0100_003e]);
        shader(
            0x0001_0050,
            &[("POSITION", 0, 0)],
            &[("SV_Position", 1, 0), ("COLOR", 0, 1)],
            &code,
        )
    }
}

#[allow(dead_code)]
pub fn padded_constant_pixel_shader() -> Vec<u8> {
    pixel(2)
}

fn pixel(registers: u32) -> Vec<u8> {
    let mut instructions = vec![0x0100_086a]; // dcl_globalFlags refactoringAllowed
    if registers != 0 {
        instructions.extend([0x0400_0059, 0x0020_8e46, 1, registers]); // dcl_constantbuffer cb1
    }
    #[rustfmt::skip]
    instructions.extend([
        0x0400_2064, 0x0010_10f2, 0, 1, // dcl_input_ps_siv linear_noperspective v0, position
        0x0300_1062, 0x0010_10f2, 1, // dcl_input_ps linear v1.xyzw
        0x0300_0065, 0x0010_20f2, 0, // dcl_output o0.xyzw
    ]);
    if registers == 2 {
        #[rustfmt::skip]
        instructions.extend([
            0x0b00_0032, 0x0010_20f2, 0, 0x0010_1e46, 1,
            0x0020_8e46, 1, 0, 0x0020_8e46, 1, 1, // mad o0, v1, cb1[0], cb1[1]
        ]);
    } else if registers == 1 {
        // mul o0, v1, cb1[0]
        instructions.extend([
            0x0800_0038,
            0x0010_20f2,
            0,
            0x0010_1e46,
            1,
            0x0020_8e46,
            1,
            0,
        ]);
    } else {
        // mul o0, v1, l(0.5,0.5,0.5,1)
        #[rustfmt::skip]
        instructions.extend([
            0x0a00_0038, 0x0010_20f2, 0, 0x0010_1e46, 1, 0x0000_4e46,
            0x3f00_0000, 0x3f00_0000, 0x3f00_0000, 0x3f80_0000,
        ]);
    }
    instructions.push(0x0100_003e); // ret
    shader(
        0x50,
        &[("SV_Position", 1, 0), ("COLOR", 0, 1)],
        &[("SV_Target", 0, 0)],
        &instructions,
    )
}

#[allow(dead_code)]
pub fn extrema_pixel_shader() -> Vec<u8> {
    #[rustfmt::skip]
    let instructions = [
        0x0300_0065, 0x0010_20f2, 0, // dcl_output o0.xyzw
        // min o0.xy, l(NaN,0.25,0,0), l(0.125,NaN,0,0)
        0x0d00_0033, 0x0010_2032, 0, 0x0000_4002, 0x7fc0_0000, 0x3e80_0000, 0, 0,
        0x0000_4002, 0x3e00_0000, 0x7fc0_0001, 0, 0,
        // max o0.zw, l(0,0,NaN,1), l(0,0,0.75,NaN)
        0x0d00_0034, 0x0010_20c2, 0, 0x0000_4002, 0, 0, 0x7fc0_0000, 0x3f80_0000,
        0x0000_4002, 0, 0, 0x3f40_0000, 0x7fc0_0001,
        0x0100_003e,
    ];
    shader(0x50, &[], &[("SV_Target", 0, 0)], &instructions)
}

#[allow(dead_code)]
pub fn id_vertex_shader() -> Vec<u8> {
    id_vertex_shader_in_lanes([0, 0])
}

pub fn id_vertex_shader_in_lanes([vertex, instance]: [u32; 2]) -> Vec<u8> {
    let vertex_decl = 0x0010_1002 | 1 << (4 + vertex);
    let instance_decl = 0x0010_1002 | 1 << (4 + instance);
    let vertex_read = 0x0010_100a | vertex << 4;
    let instance_read = 0x0010_100a | instance << 4;
    #[rustfmt::skip]
    let instructions = [
        0x0300_005f, 0x0010_10f2, 0, // dcl_input v0.xyzw
        0x0400_0060, vertex_decl, 1, 6, // dcl_input_sgv v1, vertex_id
        0x0400_0060, instance_decl, 2, 8, // dcl_input_sgv v2, instance_id
        0x0400_0067, 0x0010_20f2, 0, 1, // dcl_output_siv o0, position
        0x0300_0065, 0x0010_20f2, 1, // dcl_output o1
        0x0200_0068, 1, // dcl_temps 1
        0x0500_0036, 0x0010_20f2, 0, 0x0010_1e46, 0, // mov o0, v0
        0x0500_0056, 0x0010_0012, 0, vertex_read, 1, // utof r0.x, v1
        0x0500_0056, 0x0010_0022, 0, instance_read, 2, // utof r0.y, v2
        0x0700_0038, 0x0010_2032, 1, 0x0010_0e46, 0, 0x0000_4001, 0x3e00_0000, // mul o1.xy, r0, l(0.125)
        0x0800_0036, 0x0010_20c2, 1, 0x0000_4002, 0, 0, 0x3f00_0000, 0x3f80_0000, // mov o1.zw, l(0,0,0.5,1)
        0x0100_003e,
    ];
    let mut bytes = shader(
        0x0001_0040,
        &[
            ("POSITION", 0, 0),
            ("SV_VertexID", 6, 1),
            ("SV_InstanceID", 8, 2),
        ],
        &[("SV_Position", 1, 0), ("COLOR", 0, 1)],
        &instructions,
    );
    let input = u32::from_le_bytes(bytes[32..36].try_into().unwrap()) as usize;
    for (entry, lane) in [vertex, instance].into_iter().enumerate() {
        let mask = input + 16 + (entry + 1) * 24 + 20;
        bytes[mask..mask + 4].copy_from_slice(&(0x101u32 << lane).to_le_bytes());
    }
    bytes
}

#[allow(dead_code)]
pub fn flat_pixel_shader() -> Vec<u8> {
    #[rustfmt::skip]
    let instructions = [
        0x0300_0862, 0x0010_10f2, 1, // dcl_input_ps constant v1.xyzw
        0x0300_0065, 0x0010_20f2, 0, // dcl_output o0
        0x0500_0036, 0x0010_20f2, 0, 0x0010_1e46, 1, // mov o0, v1
        0x0100_003e,
    ];
    shader(
        0x50,
        &[("COLOR", 0, 1)],
        &[("SV_Target", 0, 0)],
        &instructions,
    )
}

#[allow(dead_code)]
pub fn reciprocal_pixel_shader(version: u32) -> Vec<u8> {
    #[rustfmt::skip]
    let instructions = [
        0x0300_0065, 0x0010_20f2, 0, // dcl_output o0.xyzw
        // rcp o0, l(2,4,8,1)
        0x0800_0081, 0x0010_20f2, 0, 0x0000_4002, 0x4000_0000, 0x4080_0000, 0x4100_0000, 0x3f80_0000,
        0x0100_003e,
    ];
    shader(version, &[], &[("SV_Target", 0, 0)], &instructions)
}

#[allow(dead_code)]
pub fn denorm_pixel_shader() -> Vec<u8> {
    #[rustfmt::skip]
    let instructions = [
        0x0300_0065, 0x0010_20f2, 0, // dcl_output o0.xyzw
        0x0200_0068, 1, // dcl_temps 1
        // mul o0.x, l(largest positive denorm), l(2^127)
        0x0700_0038, 0x0010_2012, 0, 0x0000_4001, 0x007f_ffff, 0x0000_4001, 0x7f00_0000,
        // mul r0.y, l(smallest positive normal), l(0.5)
        0x0700_0038, 0x0010_0022, 0, 0x0000_4001, 0x0080_0000, 0x0000_4001, 0x3f00_0000,
        // or o0.y, r0.y, l(0.5 as bits)
        0x0700_003c, 0x0010_2022, 0, 0x0010_001a, 0, 0x0000_4001, 0x3f00_0000,
        // mov o0.zw, l(0,0,0.25,1)
        0x0800_0036, 0x0010_20c2, 0, 0x0000_4002, 0, 0, 0x3e80_0000, 0x3f80_0000,
        0x0100_003e,
    ];
    shader(0x50, &[], &[("SV_Target", 0, 0)], &instructions)
}

#[allow(dead_code)]
pub fn varying_shaders(count: u32) -> (Vec<u8>, Vec<u8>) {
    varying_shader_pair(count, false)
}

#[allow(dead_code)]
pub fn varying_shader_pair(count: u32, pixel_uav: bool) -> (Vec<u8>, Vec<u8>) {
    assert!((1..32).contains(&count));
    let names: Vec<_> = (1..=count).map(|index| format!("VARY{index}")).collect();
    let mut varyings = vec![("SV_Position", 1, 0)];
    varyings.extend(
        names
            .iter()
            .zip(1..)
            .map(|(name, index)| (name.as_str(), 0, index)),
    );

    let mut vertex = vec![0x0300_005f, 0x0010_10f2, 0, 0x0400_0067, 0x0010_20f2, 0, 1];
    for index in 1..=count {
        vertex.extend([0x0300_0065, 0x0010_20f2, index]); // dcl_output oN
    }
    for index in 0..=count {
        vertex.extend([0x0500_0036, 0x0010_20f2, index, 0x0010_1e46, 0]); // mov oN, v0
    }
    vertex.push(0x0100_003e);

    let mut pixel = Vec::new();
    for index in 1..=count {
        pixel.extend([0x0300_1062, 0x0010_10f2, index]); // dcl_input_ps linear vN
    }
    if pixel_uav {
        pixel.extend([0x0300_009d, 0x0011_e000, 1]); // dcl_uav_raw u1
    }
    #[rustfmt::skip]
    pixel.extend([
        0x0300_0065, 0x0010_20f2, 0, // dcl_output o0
        0x0200_0068, 1, // dcl_temps 1
        0x0500_0036, 0x0010_00f2, 0, 0x0010_1e46, 1, // mov r0, v1
    ]);
    for index in 2..=count {
        pixel.extend([
            0x0700_0000,
            0x0010_00f2,
            0,
            0x0010_0e46,
            0,
            0x0010_1e46,
            index,
        ]); // add r0, r0, vN
    }
    if pixel_uav {
        // atomic_or u1, l(0,0,0,0), l(0x21)
        #[rustfmt::skip]
        pixel.extend([0x0a00_00aa, 0x0011_e000, 1, 0x0000_4002, 0, 0, 0, 0, 0x0000_4001, 0x21]);
    }
    pixel.extend([0x0500_0036, 0x0010_20f2, 0, 0x0010_0e46, 0, 0x0100_003e]);
    (
        shader(0x0001_0040, &[("POSITION", 0, 0)], &varyings, &vertex),
        shader(0x50, &varyings, &[("SV_Target", 0, 0)], &pixel),
    )
}

#[allow(dead_code)]
pub fn wide_vertex_shader(semantics: &[&str]) -> Vec<u8> {
    assert!((2..=32).contains(&semantics.len()));
    let mut inputs: Vec<_> = semantics
        .iter()
        .zip(0..)
        .map(|(&name, i)| (name, 0, i))
        .collect();
    let mut instructions = Vec::new();
    for (_, _, input) in &inputs {
        instructions.extend([0x0300_005f, 0x0010_10f2, *input]); // dcl_input vN.xyzw
    }
    let vertex_id = inputs.len() as u32;
    let instance_id = vertex_id + 1;
    let system_values = inputs.len() <= 30;
    if system_values {
        inputs.push(("SV_VertexID", 6, vertex_id));
        inputs.push(("SV_InstanceID", 8, instance_id));
        instructions.extend([
            0x0400_0060,
            0x0010_1012,
            vertex_id,
            6, // dcl_input_sgv vertex_id
            0x0400_0060,
            0x0010_1012,
            instance_id,
            8, // dcl_input_sgv instance_id
        ]);
    }
    #[rustfmt::skip]
    instructions.extend([
        0x0400_0067, 0x0010_20f2, 0, 1, // dcl_output_siv o0.xyzw, position
        0x0300_0065, 0x0010_20f2, 1,    // dcl_output o1.xyzw
        0x0200_0068, 2,                 // dcl_temps 1
        0x0500_0036, 0x0010_20f2, 0, 0x0010_1e46, 0, // mov o0, v0
        0x0500_0036, 0x0010_00f2, 0, 0x0010_1e46, 1, // mov r0, v1
    ]);
    for (_, _, input) in &inputs[2..semantics.len()] {
        instructions.extend([
            0x0700_0000,
            0x0010_00f2,
            0,
            0x0010_0e46,
            0,
            0x0010_1e46,
            *input,
        ]); // add r0, r0, vN
    }
    if system_values {
        #[rustfmt::skip]
    instructions.extend([
        0x0500_0056, 0x0010_0012, 1, 0x0010_100a, vertex_id, // utof r1.x, vertex id
        0x0500_0056, 0x0010_0022, 1, 0x0010_100a, instance_id, // utof r1.y, instance id
        // mad r0.xy, r1.xy, l(0.125), r0.xy
        0x0900_0032, 0x0010_0032, 0, 0x0010_0e46, 1, 0x0000_4001, 0x3e00_0000, 0x0010_0e46, 0,
    ]);
    }
    instructions.extend([0x0500_0036, 0x0010_20f2, 1, 0x0010_0e46, 0, 0x0100_003e]);
    shader(
        0x0001_0040,
        &inputs,
        &[("SV_Position", 1, 0), ("COLOR", 0, 1)],
        &instructions,
    )
}

#[allow(dead_code)]
pub fn wide_render_targets_pixel_shader() -> Vec<u8> {
    let outputs: Vec<_> = (0..8).map(|slot| ("SV_Target", 64, slot)).collect();
    let mut instructions = Vec::new();
    for (_, _, slot) in &outputs {
        let write = if *slot == 2 { 0x0010_2032 } else { 0x0010_20f2 };
        instructions.extend([0x0300_0065, write, *slot]); // dcl_output oN
    }
    for (_, _, slot) in &outputs {
        let write = if *slot == 2 { 0x0010_2032 } else { 0x0010_20f2 };
        let red = (*slot as f32 + 1.0) / 8.0;
        instructions.extend([
            0x0800_0036,
            write,
            *slot,
            0x0000_4002,
            red.to_bits(),
            0x3f00_0000,
            0,
            0x3f80_0000,
        ]);
    }
    instructions.push(0x0100_003e);
    shader(0x50, &[], &outputs, &instructions)
}

/// The compact 128 x 16 selector expansion would need more than a million
/// DXBC words. Each dependent SampleLevel still fits with sampler metadata.
#[allow(dead_code)]
pub fn compute_dependent_samples() -> Vec<u8> {
    #[rustfmt::skip]
    let mut code = vec![
        0x0700_1858, 0x0030_7000, 0, 17, u32::MAX, 0x5555, 5,
        0x0600_005a, 0x0030_6000, 0, 3, u32::MAX, 6,
        0x0600_009d, 0x0031_e000, 0, 0, 0, 0,
        0x0200_0068, 2,
        0x0400_009b, 1, 1, 1,
        0x0800_0036, 0x0010_00f2, 0, 0x4002, 0, 1, 0, 0,
        0x0500_0036, 0x0010_00f2, 1, 0x4001, 0,
    ];
    for _ in 0..40 {
        #[rustfmt::skip]
        code.extend([
            0x1200_0048, 0x0010_00f2, 1, 0x0010_0e46, 1,
            0x8620_7e46, 0x20001, 0, 17, 0x0010_000a, 0,
            0x0620_6000, 0, 3, 0x0010_001a, 0, 0x4001, 0,
        ]);
    }
    code.extend([
        0x0800_00a6,
        0x0021_e0f2,
        0,
        0,
        0x4001,
        0,
        0x0010_0e46,
        1,
        0x0100_003e,
    ]);
    shader(0x0005_0051, &[], &[], &code)
}

/// All four Tier 1 descriptor files are read or written by one compute thread.
#[allow(dead_code)]
pub fn compute_tier_one_registers(extra_sampler: bool) -> Vec<u8> {
    #[rustfmt::skip]
    let mut code = vec![
        0x0700_0059, 0x0030_8e46, 1, 0, 13, 1, 8, // b0..13 in space8
        0x0700_1858, 0x0030_7000, 2, 0, 127, 0x5555, 7,
        0x0600_005a, 0x0030_6000, 3, 0, 15, 6,
        0x0700_009e, 0x0031_e000, 4, 0, 7, 4, 9,
    ];
    if extra_sampler {
        code.extend([0x0600_005a, 0x0030_6000, 5, 42, 42, 14]);
    }
    code.extend([0x0200_0068, 1, 0x0400_009b, 1, 1, 1]);
    for slot in 0..128 {
        let (sampler_id, sampler) = if extra_sampler && slot == 127 {
            (5, 42)
        } else {
            (3, slot % 16)
        };
        // Sampling outside the image distinguishes WRAP from CLAMP. Convert
        // red from UNORM and add a separate constant before every write.
        #[rustfmt::skip]
        code.extend([
            0x1000_0048, 0x0010_00f2, 0, 0x4002, 1.25f32.to_bits(), 0.5f32.to_bits(), 0, 0,
            0x0020_7e46, 2, slot, 0x0020_6000, sampler_id, sampler, 0x4001, 0,
            0x0700_0038, 0x0010_0012, 0, 0x0010_000a, 0, 0x4001, 256f32.to_bits(),
            0x0500_001c, 0x0010_0012, 0, 0x0010_000a, 0,
            0x0900_001e, 0x0010_0012, 0, 0x0010_000a, 0, 0x0030_800a, 1, slot % 14, 0,
            0x0a00_00a8, 0x0021_e012, 4, slot / 16, 0x4001, slot % 16, 0x4001, 0, 0x0010_000a, 0,
        ]);
    }
    code.push(0x0100_003e);
    shader(0x0005_0051, &[], &[], &code)
}

/// Two lanes select distinct descriptors in both arrays through the nonuniform operand extension.
#[allow(dead_code)]
pub fn compute_nonuniform_uavs() -> Vec<u8> {
    #[rustfmt::skip]
    let code = [
        0x0700_0059, 0x0030_8e46, 1, 21, 22, 1, 8, // b21..22, space8
        0x0700_009e, 0x0031_e000, 2, 13, 14, 4, 9, // u13..14, space9
        0x0200_005f, 0x0002_0012, // vThreadID.x
        0x0200_0068, 2,
        0x0400_009b, 2, 1, 1,
        0x0400_0036, 0x0010_0012, 0, 0x0002_000a,
        0x0a00_0036, 0x0010_0012, 1, 0x8630_8e46, 0x20001, 1, 21, 0x0010_000a, 0, 0,
        0x0d00_00a8, 0x8621_e012, 0x20001, 2, 13, 0x0010_000a, 0, 0x4001, 0, 0x4001, 0, 0x0010_000a, 1,
        0x0100_003e,
    ];
    shader(0x0005_0051, &[], &[], &code)
}

// Both stages use t17[], space5. The vertex ID selects XY at slots 255..257,
// while the pixel position selects two color bytes and two out-of-view words.
#[allow(dead_code)]
pub fn graphics_large_srv_arrays() -> (Vec<u8>, Vec<u8>) {
    #[rustfmt::skip]
    let vertex = [
        0x0600_00a1, 0x0030_7000, 7, 17, u32::MAX, 5,
        0x0400_0060, 0x0010_1012, 0, 6,
        0x0400_0067, 0x0010_20f2, 0, 1,
        // No temporary registers. Read directly from t7[v0.x + 272]
        // into the position output, using SV_VertexID as the selector.
        0x0b00_00a5, 0x0010_2032, 0, 0x4001, 0, 0x8620_7e46, 0x20001, 7, 272, 0x0010_100a, 0,
        0x0800_0036, 0x0010_20c2, 0, 0x4002, 0, 0, 0x3f00_0000, 0x3f80_0000,
        0x0100_003e,
    ];
    #[rustfmt::skip]
    let pixel = [
        0x0600_00a1, 0x0030_7000, 7, 17, u32::MAX, 5,
        0x0400_2064, 0x0010_1012, 0, 1,
        0x0300_0065, 0x0010_20f2, 0,
        0x0200_0068, 2,
        0x0000_1835, 26,
        0, 0, 0, 0, 127, 0, 0, 0, 128, 0, 0, 0,
        999_998, 0, 0, 0, 999_999, 0, 0, 0, 128, 0, 0, 0,
        0x0500_001c, 0x0010_0012, 0, 0x0010_100a, 0,
        0x0600_0036, 0x0010_0012, 0, 0x0090_900a, 0x0010_000a, 0,
        0x0b00_00a5, 0x0010_00f2, 1, 0x4001, 0, 0x8620_7e46, 0x20001, 7, 17, 0x0010_000a, 0,
        0x0500_0056, 0x0010_00f2, 1, 0x0010_0e46, 1,
        0x0700_0038, 0x0010_20f2, 0, 0x0010_0e46, 1, 0x4001, (1f32 / 255.).to_bits(),
        0x0100_003e,
    ];
    (
        shader(
            0x0001_0051,
            &[("SV_VertexID", 6, 0)],
            &[("SV_Position", 1, 0)],
            &vertex,
        ),
        shader(
            0x51,
            &[("SV_Position", 1, 0)],
            &[("SV_Target", 64, 0)],
            &pixel,
        ),
    )
}

// Six nonuniform Texture2D.Load and GetDimensions selections.
#[allow(dead_code)]
pub fn graphics_open_textures() -> (Vec<u8>, Vec<u8>) {
    graphics_indexed_textures(3)
}

#[allow(dead_code)]
pub fn graphics_indexed_textures(shape: u32) -> (Vec<u8>, Vec<u8>) {
    #[rustfmt::skip]
    let vertex = [
        0x0400_0060, 0x0010_1012, 0, 6,
        0x0400_0067, 0x0010_20f2, 0, 1,
        0x0200_0068, 1,
        0x0000_1835, 14,
        0xbf80_0000, 0xbf80_0000, 0x3f00_0000, 0x3f80_0000,
        0xbf80_0000, 0x4040_0000, 0x3f00_0000, 0x3f80_0000,
        0x4040_0000, 0xbf80_0000, 0x3f00_0000, 0x3f80_0000,
        0x0500_0036, 0x0010_0012, 0, 0x0010_100a, 0,
        0x0600_0036, 0x0010_20f2, 0, 0x0090_9e46, 0x0010_000a, 0,
        0x0100_003e,
    ];
    let [null, last] = if shape == 3 {
        [999_998, 999_999]
    } else {
        [1, 2]
    };
    let (op, x) = match shape {
        2 | 3 | 5 | 7 | 8 => (0x0e00_002d, 0),
        4 | 9 => (0x1000_002e, 0),
        6 | 10 => (0x1300_0048, 1f32.to_bits()),
        _ => unreachable!(),
    };
    let samples = if matches!(shape, 4 | 9) { 4 << 16 } else { 0 };
    let y = u32::from(shape == 7);
    let z = u32::from(matches!(shape, 5 | 8 | 9));
    let w = if shape == 10 { 5f32.to_bits() } else { 0 };
    let mut pixel = vec![
        0x0700_0058 | shape << 11 | samples,
        0x0030_7000,
        7,
        17,
        u32::MAX,
        0x5555,
        5,
    ];
    if matches!(shape, 6 | 10) {
        pixel.extend([0x0600_005a, 0x0030_6000, 8, 3, 3, 6]);
    }
    #[rustfmt::skip]
    pixel.extend([
        0x0400_2064, 0x0010_1012, 0, 1,
        0x0300_0065, 0x0010_20f2, 0,
        0x0200_0068, 1,
        0x0000_1835, 26,
        0, 0, 0, 0, 127, 0, 0, 0, 128, 0, 0, 0,
        null, 0, 0, 0, last, 0, 0, 0, 9, 0, 0, 0,
        0x0500_001c, 0x0010_0012, 0, 0x0010_100a, 0,
        0x0600_0036, 0x0010_0012, 0, 0x0090_900a, 0x0010_000a, 0,
        op, 0x0010_2012, 0, 0x4002, x, y, z, w,
        0x8620_7e46, 0x20001, 7, 17, 0x0010_000a, 0,
    ]);
    if matches!(shape, 4 | 9) {
        pixel.extend([0x4001, 1]); // Sample index, independent of the layer.
    } else if matches!(shape, 6 | 10) {
        pixel.extend([0x0020_6000, 8, 3, 0x4001, 0]); // SampleLevel, +X face
    }
    let swizzle = if matches!(shape, 2 | 7) { 0x1d6 } else { 0x2d6 };
    let multisample = matches!(shape, 4 | 9);
    let scale = matches!(shape, 3 | 5) || multisample || shape >= 7;
    let dst = if scale { 0x0010_00e2 } else { 0x0010_20e2 };
    // The unbounded Texture2D probe writes reciprocal width to UNORM alpha.
    let reciprocal = u32::from(shape == 3) << 11;
    #[rustfmt::skip]
    pixel.extend([
        // resinfo .yzw, l(0), t7[r0.x + 17] (levels, slices, width)
        0x0b00_003d | reciprocal, dst, 0, 0x4001, 0,
        0x8620_7000 | swizzle, 0x20001, 7, 17, 0x0010_000a, 0,
    ]);
    if multisample {
        // Sample 1's X coordinate and sample count, swizzled into G and A.
        #[rustfmt::skip]
        pixel.extend([
            0x0b00_006e, 0x0010_0022, 0, 0x8620_7006, 0x20001, 7, 17, 0x0010_000a, 0, 0x4001, 1,
            0x0900_006f, 0x0010_0082, 0, 0x8620_7006, 0x20001, 7, 17, 0x0010_000a, 0,
        ]);
    }
    if scale {
        // Keep one and two local mips or slices distinguishable in UNORM.
        let green = if matches!(shape, 3 | 5) { 0.25f32 } else { 1. };
        let alpha = if multisample { 0.125f32 } else { 1. };
        #[rustfmt::skip]
        pixel.extend([
            0x0a00_0038, 0x0010_20e2, 0, 0x0010_0e46, 0,
            0x4002, 0, green.to_bits(), 0.25f32.to_bits(), alpha.to_bits(),
        ]);
    }
    if shape == 5 {
        // Texture3D reads Z = 1 at relative mips zero and one. The second
        // load replaces RESINFO width in alpha with the red channel.
        #[rustfmt::skip]
        pixel.extend([
            0x0e00_002d, 0x0010_2082, 0, 0x4002, 0, 0, 1, 1,
            0x8620_7006, 0x20001, 7, 17, 0x0010_000a, 0,
        ]);
    }
    pixel.push(0x0100_003e);
    (
        shader(
            0x0001_0051,
            &[("SV_VertexID", 6, 0)],
            &[("SV_Position", 1, 0)],
            &vertex,
        ),
        shader(
            0x51,
            &[("SV_Position", 1, 0)],
            &[("SV_Target", 64, 0)],
            &pixel,
        ),
    )
}

// Load the stencil value from G in mixed X24_G8 and X32_G8X24 views.
#[allow(dead_code)]
pub fn indexed_stencil_pixel_shader() -> Vec<u8> {
    #[rustfmt::skip]
    let pixel = [
        0x0700_1858, 0x0030_7000, 7, 17, u32::MAX, 0x4444, 5,
        0x0600_005a, 0x0030_6000, 8, 21, 21, 6,
        0x0400_2064, 0x0010_1012, 0, 1,
        0x0300_0065, 0x0010_20f2, 0,
        0x0200_0068, 1,
        0x0000_1835, 26,
        0, 0, 0, 0, 127, 0, 0, 0, 128, 0, 0, 0,
        1, 0, 0, 0, 2, 0, 0, 0, 9, 0, 0, 0,
        0x0500_001c, 0x0010_0012, 0, 0x0010_100a, 0,
        0x0600_0036, 0x0010_0012, 0, 0x0090_900a, 0x0010_000a, 0,
        0x0e00_002d, 0x0010_00e2, 0, 0x4002, 0, 0, 0, 0,
        0x8620_7e46, 0x20001, 7, 17, 0x0010_000a, 0,
        // GatherGreen entirely outside the image, preserving the loaded stencil in Y.
        0x1100_006d, 0x0010_0012, 0, 0x4002, 2f32.to_bits(), 0, 0, 0,
        0x8620_7e46, 0x20001, 7, 17, 0x0010_000a, 0, 0x0020_6556, 8, 21,
        0x0500_0056, 0x0010_00f2, 0, 0x0010_0e46, 0,
        0x0a00_0038, 0x0010_20f2, 0, 0x0010_0e46, 0,
        0x4002, (1f32 / 255.).to_bits(), (1f32 / 255.).to_bits(), 1f32.to_bits(), 1f32.to_bits(),
        0x0100_003e,
    ];
    shader(
        0x51,
        &[("SV_Position", 1, 0)],
        &[("SV_Target", 64, 0)],
        &pixel,
    )
}

// Independent nonuniform SRV and sampler indices. The ordinary path gathers
// green and reports the unbiased-coordinate LOD plus the sampler's bias.
#[allow(dead_code)]
pub fn indexed_gather_pixel_shader(comparison: bool, offset: bool) -> Vec<u8> {
    let opcode = match (comparison, offset) {
        (false, false) => 109,
        (true, false) => 126,
        (false, true) => 127,
        (true, true) => 128,
    };
    let length = 17 + 2 * u32::from(comparison) + 5 * u32::from(offset);
    // Both shaders see the same sparse sampler heap. Select disjoint rows.
    let (null, second, [a, b, c, d, e]) = if comparison {
        (1, 2, [1, 14, 19, 2044, 2045])
    } else {
        (999_998, 999_999, [0, 15, 16, 2046, 2047])
    };
    #[rustfmt::skip]
    let mut instructions = vec![
        0x0700_1858, 0x0030_7000, 7, 17, u32::MAX, 0x5555, 5,
        0x0600_005a | u32::from(comparison) << 11, 0x0030_6000, 8, 3, u32::MAX, 6,
        0x0400_2064, 0x0010_1032, 0, 1,
        0x0300_0065, 0x0010_20f2, 0,
        0x0200_0068, 1,
        0x0000_1835, 26,
        0, a, 0, 0, 127, b, 0, 0, 128, c, 0, 0,
        null, e, 0, 0, second, d, 0, 0, 9, e, 0, 0,
        0x0500_001c, 0x0010_0012, 0, 0x0010_100a, 0,
        0x0600_0036, 0x0010_0032, 0, 0x0090_9e46, 0x0010_000a, 0,
        length << 24 | opcode, 0x0010_2072, 0, 0x0010_1e46, 0,
    ];
    if offset {
        instructions.extend([0x4002, 2, 0, 0, 0]);
    }
    instructions.extend([0x8620_7e46, 0x20001, 7, 17, 0x0010_000a, 0]);
    let channel = if comparison { 0 } else { 0x550 };
    instructions.extend([0x8620_6006 | channel, 0x20001, 8, 3, 0x0010_001a, 0]);
    if comparison {
        instructions.extend([0x4001, 0x3f00_0000]);
        instructions.extend([0x0500_0036, 0x0010_2082, 0, 0x4001, 0x3f80_0000]);
    } else {
        #[rustfmt::skip]
        instructions.extend([
            0x1100_006c, 0x0010_2082, 0, 0x0010_1e46, 0,
            0x8620_7556, 0x20001, 7, 17, 0x0010_000a, 0,
            0x8620_6000, 0x20001, 8, 3, 0x0010_001a, 0,
        ]);
    }
    instructions.push(0x0100_003e);
    shader(
        0x51,
        &[("SV_Position", 1, 0)],
        &[("SV_Target", 64, 0)],
        &instructions,
    )
}

// Sample red with an explicit minimum LOD. Green, blue and alpha report
// whether the sample, gather and load respectively touched mapped texels.
#[allow(dead_code)]
pub fn indexed_feedback_pixel_shader() -> Vec<u8> {
    #[rustfmt::skip]
    let mut words = vec![
        0x0700_1858, 0x0030_7000, 7, 17, u32::MAX, 0x5555, 5,
        0x0600_005a, 0x0030_6000, 8, 3, u32::MAX, 6,
        0x0400_2064, 0x0010_1032, 0, 1,
        0x0300_0065, 0x0010_20f2, 0,
        0x0200_0068, 2,
        0x0000_1835, 26,
        111, 0, 0, 0, 127, 15, 0, 0, 128, 16, 0, 0,
        999_998, 2047, 0, 0, 999_999, 17, 0x3f80_0000, 0, 8, 0, 0, 0,
        0x0500_001c, 0x0010_0012, 0, 0x0010_100a, 0,
        0x0600_0036, 0x0010_0072, 0, 0x0090_9e46, 0x0010_000a, 0,
        // sample_d_cl_s o0.x, r1.y, (.375, .75), t[r0.x], s[r0.y], 0, 0, r0.z
        0x1c00_00e8, 0x0010_2012, 0, 0x0010_0022, 1,
        0x4002, 0x3ec0_0000, 0x3f40_0000, 0, 0,
        0x8620_7e46, 0x20001, 7, 17, 0x0010_000a, 0,
        0x8620_6000, 0x20001, 8, 3, 0x0010_001a, 0,
        0x4001, 0, 0x4001, 0, 0x0010_002a, 0,
        // gather4_s null, r1.z
        0x1500_00db, 0xd000, 0x0010_0042, 1,
        0x4002, 0x3f00_0000, 0x3f00_0000, 0, 0,
        0x8620_7e46, 0x20001, 7, 17, 0x0010_000a, 0,
        0x8620_6006, 0x20001, 8, 3, 0x0010_001a, 0,
        // ld_s null, r1.w
        0x0f00_00df, 0xd000, 0x0010_0082, 1,
        0x4002, 0, 0, 0, 0,
        0x8620_7e46, 0x20001, 7, 17, 0x0010_000a, 0,
    ];
    for lane in 1..4 {
        words.extend([
            0x0500_00ea,
            0x0010_0002 | (0x10 << lane),
            1,
            0x0010_000a | (lane << 4),
            1,
        ]);
    }
    words.extend([
        0x0900_0037,
        0x0010_20e2,
        0,
        0x0010_0e46,
        1,
        0x4001,
        0x3f80_0000,
        0x4001,
        0,
        0x0100_003e,
    ]);
    shader(
        0x51,
        &[("SV_Position", 1, 0)],
        &[("SV_Target", 64, 0)],
        &words,
    )
}

// One dispatch crosses the legacy 128-slot boundary and reads both ends of a
// million-entry heap. Lanes two and five intentionally select the same view.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ArrayInput {
    Structured,
    Raw,
    Uint,
}

#[allow(dead_code)]
pub fn compute_large_srv_array(input: ArrayInput, count: u32) -> Vec<u8> {
    indexed_buffer_reads(input, count, false)
}

#[allow(dead_code)]
pub fn compute_large_srv_array_status(input: ArrayInput, count: u32) -> Vec<u8> {
    indexed_buffer_reads(input, count, true)
}

// The first two output words sum all 129 distinct static raw SRV reads.
// The last two retain the final pair so a wrong last slot is observable.
#[allow(dead_code)]
pub fn compute_fixed_srv_sum(separate: bool) -> Vec<u8> {
    let id = |register: u32| if separate { register ^ 127 } else { 7 };
    let mut code = Vec::new();
    if separate {
        // Neither declaration nor ID order matches register order.
        for r in (17..=145).rev() {
            code.extend([0x0600_00a1, 0x0030_7000, id(r), r, r, 5]);
        }
    } else {
        code.extend([0x0600_00a1, 0x0030_7000, 7, 17, 145, 5]);
    }
    #[rustfmt::skip]
    code.extend([
        0x0700_009e, 0x0031_e000, 4, 0, 0, 16, 0,
        0x0200_005f, 0x0002_0012,
        0x0200_0068, 2,
        0x0400_009b, 6, 1, 1,
        0x0500_0036, 0x0010_0032, 0, 0x4001, 0,
    ]);
    for register in 17..=145 {
        #[rustfmt::skip]
        code.extend([
            0x0800_00a5, 0x0010_0032, 1, 0x4001, 0, 0x0020_7e46, id(register), register,
            0x0700_001e, 0x0010_0032, 0, 0x0010_0e46, 0, 0x0010_0e46, 1,
        ]);
    }
    #[rustfmt::skip]
    code.extend([
        0x0500_0036, 0x0010_00c2, 0, 0x0010_0446, 1,
        0x0900_00a8, 0x0021_e0f2, 4, 0, 0x0002_000a, 0x4001, 0, 0x0010_0e46, 0,
        0x0100_003e,
    ]);
    shader(0x0005_0051, &[], &[], &code)
}

fn indexed_buffer_reads(input: ArrayInput, count: u32, feedback: bool) -> Vec<u8> {
    let high = if count == u32::MAX { count } else { 16 + count };
    let mut code = match input {
        ArrayInput::Structured => vec![0x0700_00a2, 0x0030_7000, 7, 17, high, 8, 5],
        ArrayInput::Raw => vec![0x0600_00a1, 0x0030_7000, 7, 17, high, 5],
        ArrayInput::Uint => vec![0x0700_0858, 0x0030_7000, 7, 17, high, 0x4444, 5],
    };
    #[rustfmt::skip]
    code.extend([
        0x0700_009e,0x0031_e000,4,0,0,16,0,
        0x0200_005f,0x0002_0012,
        0x0200_0068,2,
        0x0400_009b,6,1,1,
        0x0000_1835,26,
    ]);
    for selector in [0, 127, 128, 999_998, 999_999, 128] {
        code.extend([selector, 0, 0, 0]);
    }
    #[rustfmt::skip]
    code.extend([
        0x0400_0036,0x0010_0012,0,0x0002_000a,
        0x0600_0036,0x0010_0012,0,0x0090_900a,0x0010_000a,0,
    ]);
    let (op, status, words) = match input {
        ArrayInput::Structured => (167, 227, 13),
        ArrayInput::Raw => (165, 226, 11),
        ArrayInput::Uint => (45, 223, 11),
    };
    if feedback {
        code.extend([(words + 2) << 24 | status, 0x0010_00f2, 1, 0x0010_0022, 0]);
    } else {
        code.extend([words << 24 | op, 0x0010_00f2, 1]);
    }
    code.extend([0x4001, 0]);
    if input == ArrayInput::Structured {
        code.extend([0x4001, 0]);
    }
    code.extend([0x8620_7e46, 0x20001, 7, 17, 0x0010_000a, 0]);
    if feedback {
        // Record CheckAccessFullyMapped in bit 7 without losing the alpha value.
        #[rustfmt::skip]
        code.extend([
            0x0500_00ea, 0x0010_0022, 0, 0x0010_001a, 0,
            0x0700_0001, 0x0010_0022, 0, 0x0010_001a, 0, 0x4001, 128,
            0x0700_003c, 0x0010_0082, 1, 0x0010_003a, 1, 0x0010_001a, 0,
        ]);
    }
    #[rustfmt::skip]
    code.extend([
        // bufinfo r1.z, t7[r0.x + 17].xyzw
        0x0900_0079,0x0010_0042,1,0x8620_7e46,0x20001,7,17,0x0010_000a,0,
        0x0900_00a8,0x0021_e0f2,4,0,0x0002_000a,0x4001,0,0x0010_0e46,1,
        0x0100_003e,
    ]);
    shader(0x0005_0051, &[], &[], &code)
}

fn shader(
    version: u32,
    inputs: &[(&str, u32, u32)],
    outputs: &[(&str, u32, u32)],
    instructions: &[u32],
) -> Vec<u8> {
    shader_with_patch(version, inputs, outputs, &[], instructions)
}

fn shader_with_patch(
    version: u32,
    inputs: &[(&str, u32, u32)],
    outputs: &[(&str, u32, u32)],
    patch: &[(&str, u32, u32)],
    instructions: &[u32],
) -> Vec<u8> {
    let mut program = vec![version, 2 + instructions.len() as u32];
    program.extend_from_slice(instructions);
    let mut parts = vec![
        (b"ISGN", signature(inputs, true)),
        (b"OSGN", signature(outputs, false)),
        (
            if matches!(version & 0xff, 0x50 | 0x51) {
                b"SHEX"
            } else {
                b"SHDR"
            },
            words(&program),
        ),
    ];
    if !patch.is_empty() {
        parts.push((b"PCSG", signature(patch, version >> 16 == 4)));
    }
    dxbc_parts(parts)
}

#[allow(dead_code)]
pub fn class_linked_pixel_shader() -> Vec<u8> {
    class_pixel_shader(false, false)
}

#[allow(dead_code)]
pub fn class_linked_early_return_shader() -> Vec<u8> {
    class_pixel_shader(true, false)
}

#[allow(dead_code)]
pub fn class_linked_ordinary_subroutine_shader() -> Vec<u8> {
    class_pixel_shader(false, true)
}

fn class_pixel_shader(early_return: bool, ordinary_call: bool) -> Vec<u8> {
    #[rustfmt::skip]
    let mut instructions = vec![
        0x0400_0059, 0x0020_8e46, 0, 1, // selector in cb0[0].x
        0x0200_0090, 0, 0x0200_0090, 1, // dcl_function_body fb0, fb1
        0x0400_0091, 0, 1, 0, 0x0400_0091, 1, 1, 1, // ft0={fb0}, ft1={fb1}
        0x0600_0892, 0, 1, 0x0002_0002, 0, 1, // fp0[2][1]={ft0,ft1}
        0x0300_0065, 0x0010_20f2, 0,
        0x0200_0068, 2,
        0x0600_0036, 0x0010_0012, 1, 0x0020_800a, 0, 0, // mov r1.x, cb0[0].x
        0x0600_0078, 0, 0x0421_3000, 0, 0x0010_000a, 1, // fcall fp0[r1.x][0]
        0x0500_0036, 0x0010_20f2, 0, 0x0010_0e46, 0,
        0x0100_003e,
        0x0300_002c, 0x0011_1000, 0, // label fb0
        0x0800_0036, 0x0010_00f2, 0, 0x4002, 0x3e80_0000, 0, 0, 0x3f80_0000,
        0x0500_0056, 0x0010_0022, 0, 0x0011_d01a, 0, // utof r0.y, this[0].y
        0x0100_003e,
        0x0300_002c, 0x0011_1000, 1, // label fb1
        0x0800_0036, 0x0010_00f2, 0, 0x4002, 0x3f40_0000, 0, 0, 0x3f80_0000,
        0x0500_0056, 0x0010_0022, 0, 0x0011_d01a, 1, // utof r0.y, this[1].y
        0x0100_003e,
    ];
    if early_return {
        let next_body = instructions
            .windows(3)
            .position(|words| words == [0x0300_002c, 0x0011_1000, 1])
            .unwrap();
        let ret = next_body - 1;
        #[rustfmt::skip]
        instructions.splice(ret..ret, [
            0x0100_0030, // loop
            0x0300_004c, 0x0010_000a, 1, // switch r1.x
            0x0300_0006, 0x4001, 0, // case 0: break
            0x0100_0002,
            0x0100_000a, // default: retc_nz r1.x; break
            0x0304_003f, 0x0010_000a, 1,
            0x0100_0002,
            0x0100_0017, // endswitch
            0x0100_0002, // break
            0x0100_0016, // endloop
            0x0500_0036, 0x0010_0012, 0, 0x4001, 0x3f00_0000, // mov r0.x, l(0.5)
        ]);
    }
    if ordinary_call {
        let next_body = instructions
            .windows(3)
            .position(|words| words == [0x0300_002c, 0x0011_1000, 1])
            .unwrap();
        let ret = next_body - 1;
        instructions.splice(ret..ret, [0x0300_0004, 0x0010_a000, 71]);
        #[rustfmt::skip]
        instructions.extend([
            0x0300_002c, 0x0010_a000, 71,
            0x0500_0036, 0x0010_0042, 0, 0x4001, 0.25f32.to_bits(),
            0x0100_003e,
        ]);
    }
    let metadata = words(&[
        1,
        2,
        1,
        2,
        0,
        44,
        28, // two class types, one span covering two slots
        2,
        2,
        84,
        88, // slot span, two type IDs and table IDs
        96,
        0x0001_0000,
        0,
        100,
        0x0001_0000,
        0, // names and arity
        104,
        0,
        0x0001_0000,
        0, // Named type 0 at constant vector 1
        0x0001_0000,
        0,
        1, // type IDs 0/1, table IDs 0/1
        0x0064_6552,
        0x0044_6552, // "Red", "ReD"
        0x656d_614e,
        0x64, // "Named"
    ]);
    let mut executable = vec![0x50, instructions.len() as u32 + 2];
    executable.extend(instructions);
    dxbc_parts(vec![
        (b"ISGN", signature(&[], true)),
        (b"OSGN", signature(&[("SV_Target", 64, 0)], false)),
        (b"IFCE", metadata),
        (b"SHEX", words(&executable)),
    ])
}

#[allow(dead_code)]
pub fn class_linked_mixed_resource_shader() -> Vec<u8> {
    #[rustfmt::skip]
    let mut instructions = vec![
        0x0400_1858, 0x0010_7000, 0, 0x5555, // unrelated static Texture2D t0
        0x0200_0090, 0, 0x0200_0090, 1,
        0x0400_0091, 0, 1, 0, 0x0400_0091, 1, 1, 1,
        0x0500_0092, 0, 1, 0x0001_0001, 0, // interface 0 only accepts table 0
        0x0500_0092, 1, 1, 0x0001_0001, 1, // interface 1 only accepts table 1
        0x0300_0065, 0x0010_20f2, 0,
        0x0200_0068, 1,
        0x0500_0036, 0x0010_00f2, 0, 0x4001, 0,
        0x0500_0078, 0, 0x0021_3000, 0, 0,
        0x0500_0078, 0, 0x0021_3000, 1, 0,
        0x0500_0036, 0x0010_20f2, 0, 0x0010_0e46, 0,
        0x0500_0036, 0x0010_20c2, 0, 0x4001, 0x3f80_0000,
        0x0100_003e,
    ];
    for (id, dims) in [(0, 3), (1, 5)] {
        #[rustfmt::skip]
        instructions.extend([
            0x0300_002c, 0x0011_1000, id, // label fb0/fb1
            0x0500_0036, 0x0010_00c2, 0, 0x0011_de46, id, // mov r0.zw, this[id].zw
            // sample r0.(x/y), l(0.5,0.5,0.5,0), t[r0.z].x, s[r0.w]
            0x9000_0045, 0x8000_0002 | (dims << 6), 0x0015_5543,
            0x0010_0002 | (0x10 << id), 0,
            0x4002, 0x3f00_0000, 0x3f00_0000, 0x3f00_0000, 0,
            0x0090_7006, 0x0010_002a, 0, 0x0090_6000, 0x0010_003a, 0,
            0x0100_003e,
        ]);
    }
    let metadata = words(&[
        0,
        2,
        2,
        2,
        0,
        60,
        28,
        1,
        1,
        84,
        88,
        1,
        1,
        86,
        92,
        96,
        0,
        0x0001_0001,
        100,
        0,
        0x0001_0001,
        0x0001_0000,
        0,
        1,
        0x0070_614d,
        0x006c_6f56,
    ]);
    let mut executable = vec![0x50, instructions.len() as u32 + 2];
    executable.extend(instructions);
    dxbc_parts(vec![
        (b"ISGN", signature(&[], true)),
        (b"OSGN", signature(&[("SV_Target", 64, 0)], false)),
        (b"IFCE", metadata),
        (b"SHEX", words(&executable)),
    ])
}

#[allow(dead_code)]
pub fn class_linked_large_shared_method_shader() -> Vec<u8> {
    #[rustfmt::skip]
    let mut instructions = vec![
        0x0400_0059, 0x0020_8e46, 0, 1,
        0x0200_0090, 0,
        0x0400_0091, 0, 1, 0,
        0x0500_0892, 0, 1, 0x00fd_0001, 0,
        0x0300_0065, 0x0010_20f2, 0,
        0x0200_0068, 2,
        0x0600_0036, 0x0010_0012, 1, 0x0020_800a, 0, 0,
        0x0600_0078, 0, 0x0421_3000, 0, 0x0010_000a, 1,
        0x0500_0036, 0x0010_20f2, 0, 0x0010_0e46, 0,
        0x0100_003e,
        0x0300_002c, 0x0011_1000, 0,
    ];
    instructions.extend(std::iter::repeat_n(0x0100_003a, 4500));
    instructions.extend([
        0x0500_0036,
        0x0010_00f2,
        0,
        0x4001,
        0x3f80_0000,
        0x0100_003e,
    ]);
    let metadata = words(&[
        0,
        1,
        1,
        253,
        0,
        44,
        28,
        253,
        1,
        56,
        60,
        64,
        0,
        0,
        0,
        0,
        0x0065_6e4f,
    ]);
    let mut executable = vec![0x50, instructions.len() as u32 + 2];
    executable.extend(instructions);
    dxbc_parts(vec![
        (b"ISGN", signature(&[], true)),
        (b"OSGN", signature(&[("SV_Target", 64, 0)], false)),
        (b"IFCE", metadata),
        (b"SHEX", words(&executable)),
    ])
}

#[allow(dead_code)]
pub fn class_linked_interior_pointer_shader() -> Vec<u8> {
    #[rustfmt::skip]
    let instructions = [
        0x0200_0090, 0, 0x0200_0090, 1,
        0x0400_0091, 0, 1, 0, 0x0400_0091, 1, 1, 1,
        0x0600_0092, 0, 1, 0x0002_0002, 0, 1, // dcl_interface fp0[2][1]
        0x0300_0065, 0x0010_20f2, 0,
        0x0200_0068, 1,
        0x0500_0078, 0, 0x0021_3000, 1, 0, // fcall fp1[0][0] routes to fp0[1][0]
        0x0500_0056, 0x0010_0022, 0, 0x0011_d01a, 1, // main reads this[1].y
        0x0500_0036, 0x0010_20f2, 0, 0x0010_0e46, 0,
        0x0100_003e,
        0x0300_002c, 0x0011_1000, 0,
        0x0800_0036, 0x0010_00f2, 0, 0x4002, 0x3e80_0000, 0, 0, 0x3f80_0000,
        0x0100_003e,
        0x0300_002c, 0x0011_1000, 1,
        0x0800_0036, 0x0010_00f2, 0, 0x4002, 0x3f40_0000, 0, 0, 0x3f80_0000,
        0x0100_003e,
    ];
    let metadata = words(&[
        0,
        2,
        1,
        2,
        0,
        44,
        28,
        2,
        2,
        68,
        72,
        80,
        0x0001_0000,
        0,
        84,
        0x0001_0000,
        0,
        0x0001_0000,
        0,
        1,
        0x0064_6552,
        0x0044_6552,
    ]);
    let mut executable = vec![0x50, instructions.len() as u32 + 2];
    executable.extend(instructions);
    dxbc_parts(vec![
        (b"ISGN", signature(&[], true)),
        (b"OSGN", signature(&[("SV_Target", 64, 0)], false)),
        (b"IFCE", metadata),
        (b"SHEX", words(&executable)),
    ])
}

#[allow(dead_code)]
pub fn class_runtime_offset_shader(literal_count: u32) -> Vec<u8> {
    #[rustfmt::skip]
    let mut code = vec![
        0x0400_0059, 0x0020_8e46, 0, 1,
        0x0200_0090, 0,
        0x0400_0091, 0, 1, 0,
        0x0500_0092, 0, 1, 0x0002_0001, 0,
        0x0300_0065, 0x0010_20f2, 0,
        0x0200_0068, 2,
    ];
    code.extend([0x0000_1835, literal_count * 4 + 2]);
    code.extend([0x3f00_0000, 0, 0, 0x3f80_0000]);
    if literal_count > 1 {
        code.resize(code.len() + (literal_count as usize - 1) * 4, 0);
        let end = code.len();
        code[end - 2] = 0x3f40_0000;
    }
    #[rustfmt::skip]
    code.extend([
        0x0600_0036, 0x0010_0012, 1, 0x0020_800a, 0, 0,
        0x0500_0078, 0, 0x0021_3000, 0, 0,
        0x0500_0036, 0x0010_20f2, 0, 0x0010_0e46, 0,
        0x0500_0036, 0x0010_2082, 0, 0x4001, 0x3f80_0000,
        0x0100_003e,
        0x0300_002c, 0x0011_1000, 0,
    ]);
    #[rustfmt::skip]
    code.extend([
        0x0600_0036, 0x0010_00f2, 0, 0x0090_9e46, 0x0010_000a, 1, // mov r0, icb[r1.x]
        0x0600_0056, 0x0010_0022, 0, 0x0091_d01a, 0x0010_000a, 1, // utof r0.y, this[r1.x].y
    ]);
    code.push(0x0100_003e);
    let metadata = words(&[
        0,
        1,
        1,
        2,
        0,
        44,
        28,
        2,
        1,
        56,
        60,
        64,
        0x10000,
        0,
        0,
        0,
        0x0065_6e4f,
    ]);
    let mut executable = vec![0x50, code.len() as u32 + 2];
    executable.extend(code);
    dxbc_parts(vec![
        (b"ISGN", signature(&[], true)),
        (b"OSGN", signature(&[("SV_Target", 64, 0)], false)),
        (b"IFCE", metadata),
        (b"SHEX", words(&executable)),
    ])
}

#[allow(dead_code)]
pub fn class_runtime_cb_slot_shader() -> Vec<u8> {
    #[rustfmt::skip]
    let code = [
        0x0400_0059, 0x0020_8e46, 0, 1,
        0x0200_0090, 0,
        0x0400_0091, 0, 1, 0,
        0x0500_0092, 0, 1, 0x0002_0001, 0,
        0x0300_0065, 0x0010_20f2, 0,
        0x0200_0068, 2,
        0x0600_0036, 0x0010_0012, 1, 0x0020_800a, 0, 0,
        0x0500_0078, 0, 0x0021_3000, 0, 0,
        0x0500_0036, 0x0010_20f2, 0, 0x0010_0e46, 0,
        0x0500_0036, 0x0010_2082, 0, 0x4001, 0x3f80_0000,
        0x0100_003e,
        0x0300_002c, 0x0011_1000, 0,
        // r0.xy = this[r1.x].xy
        0x0600_0036, 0x0010_0032, 0, 0x0091_de46, 0x0010_000a, 1,
        // r0 = cb[r0.x + 0][r0.y + 1], with slots derived from class metadata
        0x0a00_0036, 0x0010_00f2, 0, 0x06e0_8e46, 0, 0x0010_000a, 0, 1, 0x0010_001a, 0,
        0x0100_003e,
    ];
    #[rustfmt::skip]
    let metadata = words(&[
        0, 1, 1, 2, 0, 44, 28, 2, 1, 56, 60, 64, 0x20000, 0, 0, 0, 0x0065_6e4f,
    ]);
    let mut executable = vec![0x50, code.len() as u32 + 2];
    executable.extend(code);
    dxbc_parts(vec![
        (b"ISGN", signature(&[], true)),
        (b"OSGN", signature(&[("SV_Target", 64, 0)], false)),
        (b"IFCE", metadata),
        (b"SHEX", words(&executable)),
    ])
}

#[allow(dead_code)]
pub fn class_runtime_texture_array_shader(dimension: u32, integer: bool) -> Vec<u8> {
    #[rustfmt::skip]
    let mut code = vec![
        0x0400_0059, 0x0020_8e46, 0, 1,
        0x0200_0090, 0,
        0x0400_0091, 0, 1, 0,
        0x0500_0092, 0, 1, 0x0001_0001, 0,
        0x0300_0065, 0x0010_20f2, 0,
        0x0200_0068, 2,
        0x0600_0036, 0x0010_0032, 1, 0x0020_8e46, 0, 0, // Texture and sampler indices in cb0[0].xy
        0x0500_0078, 0, 0x0021_3000, 0, 0,
        0x0500_0036, 0x0010_20f2, 0, 0x0010_0e46, 0,
        0x0500_0036, 0x0010_2082, 0, 0x4001, 0x3f80_0000,
        0x0100_003e,
        0x0300_002c, 0x0011_1000, 0,
        0x0500_0036, 0x0010_00c2, 0, 0x0011_de46, 0, // this[0].zw
        0x0700_0001, 0x0010_0012, 1, 0x0010_000a, 1, 0x4001, 255, // and r1.x, r1.x, 255
        0x0700_001e, 0x0010_0042, 0, 0x0010_002a, 0, 0x0010_000a, 1, // iadd r0.z, this[0].z, index.x
    ];
    let shape = 0x8000_0002 | (dimension << 6);
    if integer {
        #[rustfmt::skip]
        code.extend([
            // ld r0, l(0,0,0,0), t[r0.z] (uint)
            0x8d00_002d, shape, (0x4444 << 6) | 3, 0x0010_00f2, 0,
            0x4002, 0, 0, 0, 0, 0x0090_7e46, 0x0010_002a, 0,
            0x0500_0056, 0x0010_00f2, 0, 0x0010_0e46, 0,
        ]);
    } else {
        #[rustfmt::skip]
        code.extend([
            0x0700_001e, 0x0010_0082, 0, 0x0010_003a, 0, 0x0010_001a, 1, // sampler base + index.y
            // sample r0, l(.625,.625,.625,0), t[r0.z], s[r0.w]
            0x9000_0045, shape, (0x5555 << 6) | 3, 0x0010_00f2, 0,
            0x4002, 0x3f20_0000, 0x3f20_0000, 0x3f20_0000, 0,
            0x0090_7e46, 0x0010_002a, 0, 0x0090_6000, 0x0010_003a, 0,
        ]);
    }
    code.push(0x0100_003e);
    let metadata = words(&[
        0,
        1,
        1,
        1,
        0,
        44,
        28,
        1,
        1,
        56,
        60,
        64,
        0,
        if integer { 2 } else { 0x0002_0002 },
        0,
        0,
        0x0065_6e4f,
    ]);
    let mut executable = vec![0x50, code.len() as u32 + 2];
    executable.extend(code);
    dxbc_parts(vec![
        (b"ISGN", signature(&[], true)),
        (b"OSGN", signature(&[("SV_Target", 64, 0)], false)),
        (b"IFCE", metadata),
        (b"SHEX", words(&executable)),
    ])
}

#[allow(dead_code)]
pub fn uniform_cb_slot_pixel_shader() -> Vec<u8> {
    #[rustfmt::skip]
    let code = [
        0x0400_0059, 0x0020_8e46, 0, 1,
        0x0400_0859, 0x0020_8e46, 3, 2,
        0x0400_0859, 0x0020_8e46, 5, 2,
        0x0300_0065, 0x0010_20f2, 0,
        0x0200_0068, 2,
        0x0800_0036, 0x0010_00f2, 0, 0x4002, 0x3e80_0000, 0, 0, 0x3f80_0000,
        0x0600_0036, 0x0010_0032, 1, 0x0020_8e46, 0, 0, // cb0[0].xy selects slot and vector
        0x0b00_0000, 0x0010_20f2, 0, // add o0, cb[r1.x+3][r1.y], r0
        0x04e0_8e46, 3, 0x0010_000a, 1, 0x0010_001a, 1, 0x0010_0e46, 0,
        0x0100_003e,
    ];
    shader(0x50, &[], &[("SV_Target", 64, 0)], &code)
}

#[allow(dead_code)]
pub fn uniform_texture_sampler_slots_shader(dimension: u32) -> Vec<u8> {
    let code = uniform_texture_sampler_slots_code(dimension);
    shader(0x50, &[], &[("SV_Target", 64, 0)], &code)
}

fn uniform_texture_sampler_slots_code(dimension: u32) -> Vec<u32> {
    let declaration = 0x0400_0058 | (dimension << 11);
    #[rustfmt::skip]
    let code = vec![
        declaration, 0x0010_7000, 4, 0x5555,
        declaration, 0x0010_7000, 7, 0x5555,
        0x0400_1858, 0x0010_7000, 9, 0x4444, // unrelated UINT Texture2D
        0x0300_005a, 0x0010_6000, 2,
        0x0300_005a, 0x0010_6000, 6,
        0x0400_0059, 0x0020_8e46, 0, 1,
        0x0300_0065, 0x0010_20f2, 0,
        0x0200_0068, 1,
        0x0600_0036, 0x0010_0032, 0, 0x0020_8e46, 0, 0,
        // sample o0, l(.625,.625,.625,0), t[r0.x+4], s[r0.y+2]
        0x9200_0045, 0x8000_0002 | (dimension << 6), (0x5555 << 6) | 3, 0x0010_20f2, 0,
        0x4002, 0x3f20_0000, 0x3f20_0000, 0x3f20_0000, 0,
        0x00d0_7e46, 4, 0x0010_000a, 0, 0x00d0_6000, 2, 0x0010_001a, 0,
        0x0100_003e,
    ];
    code
}

#[allow(dead_code)]
pub fn uniform_slots_with_class_shader(dimension: u32) -> Vec<u8> {
    #[rustfmt::skip]
    let mut code = vec![
        0x0200_0090, 0, // function body
        0x0400_0091, 0, 1, 0, // table
        0x0500_0092, 0, 1, 0x0001_0001, 0, // interface
        0x0400_0059, 0x0020_8e46, 3, 1,
        0x0400_0059, 0x0020_8e46, 7, 1,
    ];
    let mut ordinary = uniform_texture_sampler_slots_code(dimension);
    ordinary.pop();
    code.append(&mut ordinary);
    #[rustfmt::skip]
    code.extend([
        // mov o0.g, cb[r0.y+3][0].x
        0x0800_0036, 0x0010_2022, 0, 0x00e0_800a, 3, 0x0010_001a, 0, 0,
        0x0500_0078, 0, 0x0021_3000, 0, 0, // fcall fp0[0][0]
        0x0100_003e,
        0x0300_002c, 0x0011_1000, 0,
        0x0500_0036, 0x0010_2042, 0, 0x4001, 0x3e80_0000, // mov o0.b, 0.25
        0x0100_003e,
    ]);
    let metadata = words(&[
        0,
        1,
        1,
        1,
        0,
        44,
        28,
        1,
        1,
        56,
        60,
        64,
        0,
        0,
        0,
        0,
        0x0065_6e4f,
    ]);
    let mut executable = vec![0x50, code.len() as u32 + 2];
    executable.extend(code);
    dxbc_parts(vec![
        (b"ISGN", signature(&[], true)),
        (b"OSGN", signature(&[("SV_Target", 64, 0)], false)),
        (b"IFCE", metadata),
        (b"SHEX", words(&executable)),
    ])
}

#[allow(dead_code)]
pub fn uniform_raw_buffer_slots_shader() -> Vec<u8> {
    #[rustfmt::skip]
    let code = [
        0x0300_00a1, 0x0010_7000, 4,
        0x0300_00a1, 0x0010_7000, 7,
        0x0400_00a2, 0x0010_7000, 9, 16, // incompatible structured resource
        0x0400_0059, 0x0020_8e46, 0, 1,
        0x0300_0065, 0x0010_20f2, 0,
        0x0200_0068, 1,
        0x0600_0036, 0x0010_0012, 0, 0x0020_800a, 0, 0,
        // ld_raw o0, l(0), t[r0.x+4]
        0x0900_00a5, 0x0010_20f2, 0, 0x4001, 0,
        0x00d0_7e46, 4, 0x0010_000a, 0,
        0x0100_003e,
    ];
    shader(0x50, &[], &[("SV_Target", 64, 0)], &code)
}

#[allow(dead_code)]
pub fn lod_pixel_shader(version: u32, dimension: u32) -> Vec<u8> {
    #[rustfmt::skip]
    let code = [
        0x0400_0058 | (dimension << 11), 0x0010_7000, 4, 0x5555,
        0x0300_005a, 0x0010_6000, 2,
        0x0400_2064, 0x0010_1072, 0, 1, // dcl_input_ps_siv v0.xyz, position
        0x0300_0065, 0x0010_20f2, 0,
        0x0200_0068, 1,
        0x0700_0038, 0x0010_0072, 0, 0x0010_1e46, 0, 0x4001, 0x3f00_0000, // mul r0.xyz, v0.xyz, 0.5
        0x0900_006c, 0x0010_20f2, 0, 0x0010_0e46, 0, 0x0010_7e46, 4, 0x0010_6000, 2,
        0x0500_0036, 0x0010_2082, 0, 0x4001, 0x3f80_0000,
        0x0100_003e,
    ];
    shader(
        version,
        &[("SV_Position", 1, 0)],
        &[("SV_Target", 64, 0)],
        &code,
    )
}

fn dxbc_parts(parts: Vec<(&[u8; 4], Vec<u8>)>) -> Vec<u8> {
    let count = parts.len();
    let mut data = vec![0; 32 + 4 * count];
    data[..4].copy_from_slice(b"DXBC");
    data[20..24].copy_from_slice(&1u32.to_le_bytes());
    data[28..32].copy_from_slice(&(count as u32).to_le_bytes());
    for (part, (tag, content)) in parts.into_iter().enumerate() {
        let offset = data.len() as u32;
        data[32 + part * 4..36 + part * 4].copy_from_slice(&offset.to_le_bytes());
        data.extend_from_slice(tag);
        data.extend_from_slice(&(content.len() as u32).to_le_bytes());
        data.extend(content);
    }
    let size = data.len() as u32;
    data[24..28].copy_from_slice(&size.to_le_bytes());
    data
}

fn signature(elements: &[(&str, u32, u32)], is_input: bool) -> Vec<u8> {
    let mut data = words(&[elements.len() as u32, 8]);
    data.resize(8 + elements.len() * 24, 0);
    for (index, (name, system_value, register)) in elements.iter().enumerate() {
        let entry = 8 + index * 24;
        let name_offset = data.len() as u32;
        let (semantic_index, component, mask) = match (*system_value, *register) {
            (2, _) => (0, 3, 3),
            (3, _) => (0, 3, 12),
            (4..=10 | 66 | 69 | 70, _) => (0, 1, 1),
            (14 | 65 | 67 | 68, _) => (0, 3, 1),
            (13, index) => (index, 3, 1),
            (64, 2) => (2, 3, 3),
            (64, target) => (target, 3, 15),
            _ => (0, 3, 15),
        };
        let used = if is_input { mask << 8 } else { 0 };
        data[entry..entry + 24].copy_from_slice(&words(&[
            name_offset,
            semantic_index,
            *system_value,
            component,
            *register,
            mask | used,
        ]));
        data.extend_from_slice(name.as_bytes());
        data.push(0);
    }
    data.resize(data.len().next_multiple_of(4), 0);
    data
}

fn words(data: &[u32]) -> Vec<u8> {
    data.iter().flat_map(|word| word.to_le_bytes()).collect()
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum PreRasterEffect {
    Raw,
    Counted,
    Typed,
}

#[allow(dead_code)]
pub fn patch_only_tessellation_shaders() -> (Vec<u8>, Vec<u8>) {
    patch_only_tessellation(0, false)
}

#[allow(dead_code)]
pub fn patch_only_tessellation_with_subsets(rows: u32) -> (Vec<u8>, Vec<u8>) {
    patch_only_tessellation(rows, false)
}

#[allow(dead_code)]
pub fn atomic_tessellation_shaders() -> (Vec<u8>, Vec<u8>) {
    patch_only_tessellation_effect(0, Some(PreRasterEffect::Raw), false)
}

#[allow(dead_code)]
pub fn counted_tessellation_shaders() -> (Vec<u8>, Vec<u8>) {
    patch_only_tessellation_effect(0, Some(PreRasterEffect::Counted), false)
}

#[allow(dead_code)]
pub fn typed_uav_tessellation_shaders() -> (Vec<u8>, Vec<u8>) {
    patch_only_tessellation_effect(0, Some(PreRasterEffect::Typed), false)
}

#[allow(dead_code)]
pub fn fence_only_hull_shader() -> Vec<u8> {
    patch_only_tessellation_effect(0, None, true).0
}

fn patch_only_tessellation(rows: u32, atomic: bool) -> (Vec<u8>, Vec<u8>) {
    patch_only_tessellation_effect(rows, atomic.then_some(PreRasterEffect::Raw), false)
}

fn patch_only_tessellation_effect(
    rows: u32,
    atomic: Option<PreRasterEffect>,
    fence_only: bool,
) -> (Vec<u8>, Vec<u8>) {
    let patch = [
        ("SV_TessFactor", 13, 0),
        ("SV_TessFactor", 13, 1),
        ("SV_TessFactor", 13, 2),
        ("SV_InsideTessFactor", 14, 3),
        ("PATCHCOLOR", 0, 4),
    ];
    let two = 2f32.to_bits();
    let one = 1f32.to_bits();
    #[rustfmt::skip]
    let hull = [
        0x0100_0071,
        0x0100_1893, 0x0100_0094, // three input control points, zero output
        0x0100_1095, 0x0100_0896, 0x0100_1897,
        0x0100_0073, // Fork phase only
        0x0400_0067, 0x0010_2012, 0, 17,
        0x0400_0067, 0x0010_2012, 1, 18,
        0x0400_0067, 0x0010_2012, 2, 19,
        0x0400_0067, 0x0010_2012, 3, 20,
        0x0300_0065, 0x0010_20f2, 4,
        0x0300_0004, 0x0010_a000, 0,
        0x0100_003e,
        0x0300_002c, 0x0010_a000, 0, // Phase-local subroutine fills the patch outputs.
        0x0500_0036, 0x0010_2012, 0, 0x4001, two,
        0x0500_0036, 0x0010_2012, 1, 0x4001, two,
        0x0500_0036, 0x0010_2012, 2, 0x4001, two,
        0x0500_0036, 0x0010_2012, 3, 0x4001, two,
        0x0800_0036, 0x0010_20f2, 4, 0x4002, 0, one, 0, one,
        0x0100_003e,
    ];
    #[rustfmt::skip]
    let domain = [
        0x0100_0093, 0x0100_1095, // zero input control points, triangle
        0x0300_005f, 0x0011_b0f2, 4, // vpc[4]
        0x0200_005f, 0x0001_c072,
        0x0400_0067, 0x0010_20f2, 0, 1,
        0x0300_0065, 0x0010_20f2, 1,
        0x0800_0032, 0x0010_2012, 0, 0x0001_c00a, 0x4001, two, 0x4001, (-1f32).to_bits(),
        0x0800_0032, 0x0010_2022, 0, 0x0001_c01a, 0x4001, (-2f32).to_bits(), 0x4001, one,
        0x0800_0036, 0x0010_20c2, 0, 0x4002, 0, 0, 0.5f32.to_bits(), one,
        0x0500_0036, 0x0010_20f2, 1, 0x0011_be46, 4,
        0x0100_003e,
    ];
    let mut hull = hull.to_vec();
    let mut domain = domain.to_vec();
    if atomic == Some(PreRasterEffect::Counted) {
        hull.splice(6..6, [0x0480_009e, 0x0011_e000, 1, 4]);
        hull.splice(30..30, [0x0400_00b2, 0x0000_d000, 0x0011_e000, 1]);
        domain.splice(14..14, [0x0480_009e, 0x0011_e000, 1, 4, 0x0200_0068, 1]);
        #[rustfmt::skip]
        domain.splice(domain.len() - 6..domain.len() - 1, [
            0x0500_00b2, 0x0010_0012, 0, 0x0011_e000, 1,
            0x0700_004f, 0x0010_0012, 0, 0x0010_000a, 0, 0x4001, 22,
            0x0f00_0037, 0x0010_20f2, 1, 0x0010_000a, 0,
            0x4002, 0, one, 0, one,
            0x4002, one, 0, 0, one,
        ]);
    } else if atomic.is_some() {
        #[rustfmt::skip]
        hull.splice(6..6, [0x0300_009d, 0x0011_e000, 1]); // common UAV declaration
        #[rustfmt::skip]
        hull.splice(29..29, [
            0x0700_00ad, 0x0011_e000, 1, 0x4001, 0, 0x4001, 1, // atomic_iadd u1, 0, 1
        ]);
        #[rustfmt::skip]
        domain.splice(14..14, [0x0300_009d, 0x0011_e000, 1, 0x0200_0068, 1]);
        #[rustfmt::skip]
        domain.splice(domain.len() - 6..domain.len() - 1, [
            0x0900_00b4, 0x0010_0012, 0, 0x0011_e000, 1, 0x4001, 4, 0x4001, 1, // imm_atomic_iadd r0.x, u1, 4, 1
            0x0700_004f, 0x0010_0012, 0, 0x0010_000a, 0, 0x4001, 7, // ult r0.x, r0.x, 7
            0x0f00_0037, 0x0010_20f2, 1, 0x0010_000a, 0, // movc o1, r0.x, green, red
            0x4002, 0, one, 0, one,
            0x4002, one, 0, 0, one,
        ]);
    }
    if atomic == Some(PreRasterEffect::Typed) {
        hull = use_texture_atomics(hull);
        domain = use_texture_atomics(domain);
    }
    if fence_only {
        hull.insert(hull.len() - 1, 0x0100_40be); // sync_uglobal
    }
    let input = if rows == 0 {
        [].as_slice()
    } else {
        #[rustfmt::skip]
        hull.splice(7..7, [
            0x0400_005f, 0x0021_9082, rows, 1, // dcl_input vicp[rows][1].w
            0x0200_0068, 1,
        ]);
        let end = hull.len() - 1;
        #[rustfmt::skip]
        hull.splice(end..end, [
            0x0500_0036, 0x0010_0012, 0, 0x4001, 1, // mov r0.x, 1
            0x0700_0036, 0x0010_2012, 4, 0x00a1_9ff6, 0x0010_000a, 0, 1, // mov o4.r, vicp[r0.x][1].w
        ]);
        [("COLOR", 0, 1)].as_slice()
    };
    (
        shader_with_patch(0x0003_0050, input, &[], &patch, &hull),
        shader_with_patch(
            0x0004_0050,
            &[],
            &[("SV_Position", 1, 0), ("COLOR", 0, 1)],
            &patch,
            &domain,
        ),
    )
}

#[allow(dead_code)]
pub fn triangle_tessellation_shaders(factor: f32) -> (Vec<u8>, Vec<u8>) {
    triangle_tessellation_pair(factor, false, false, false, None, false)
}

#[allow(dead_code)]
pub fn varying_triangle_tessellation_shaders() -> (Vec<u8>, Vec<u8>) {
    triangle_tessellation_program(2., Some(2.), false, false, false, None, DomainOutput::Color)
}

#[allow(dead_code)]
pub fn pooled_unit_triangle_tessellation_shaders() -> (Vec<u8>, Vec<u8>) {
    triangle_tessellation_program(
        1.,
        Some(64.),
        false,
        false,
        false,
        None,
        DomainOutput::Color,
    )
}

#[allow(dead_code)]
pub fn varying_large_triangle_tessellation_shaders() -> (Vec<u8>, Vec<u8>) {
    triangle_tessellation_program(
        9.,
        Some(64.),
        false,
        false,
        false,
        None,
        DomainOutput::Color,
    )
}

#[allow(dead_code)]
pub fn varying_maximum_triangle_tessellation_shaders() -> (Vec<u8>, Vec<u8>) {
    triangle_tessellation_program(
        64.,
        Some(64.),
        false,
        false,
        false,
        None,
        DomainOutput::Color,
    )
}

#[allow(dead_code)]
pub fn distance_tessellation_shaders() -> (Vec<u8>, Vec<u8>) {
    triangle_tessellation_pair(1., false, false, false, None, true)
}

#[allow(dead_code)]
pub fn triangle_tessellation_patch_id_shader(factor: f32) -> Vec<u8> {
    triangle_tessellation_pair(factor, true, false, false, None, false).1
}

#[allow(dead_code)]
pub fn wide_tessellation_domain() -> Vec<u8> {
    triangle_tessellation_pair(2., false, true, false, None, false).1
}

#[allow(dead_code)]
pub fn tessellation_interpolation_domain() -> Vec<u8> {
    triangle_tessellation_pair(2., false, true, true, None, false).1
}

#[allow(dead_code)]
pub fn sampled_tessellation_shaders() -> (Vec<u8>, Vec<u8>) {
    triangle_tessellation_pair(
        1.,
        false,
        false,
        false,
        Some(ExtendedResource::Texture(1)),
        false,
    )
}

#[allow(dead_code)]
pub fn buffer_tessellation_shaders() -> (Vec<u8>, Vec<u8>) {
    triangle_tessellation_pair(
        1.,
        false,
        false,
        false,
        Some(ExtendedResource::Buffer),
        false,
    )
}

#[allow(dead_code)]
pub fn typed_buffer_tessellation_shaders() -> (Vec<u8>, Vec<u8>) {
    triangle_tessellation_pair(
        1.,
        false,
        false,
        false,
        Some(ExtendedResource::TypedBuffer),
        false,
    )
}

#[allow(dead_code)]
pub fn wide_buffer_tessellation_shaders() -> (Vec<u8>, Vec<u8>) {
    triangle_tessellation_pair(
        1.,
        false,
        false,
        false,
        Some(ExtendedResource::WideBuffer),
        false,
    )
}

#[allow(dead_code)]
pub fn constant_tessellation_shaders() -> (Vec<u8>, Vec<u8>) {
    triangle_tessellation_pair(
        1.,
        false,
        false,
        false,
        Some(ExtendedResource::Constants),
        false,
    )
}

fn extended_constants() -> impl Iterator<Item = u32> {
    (0..14).flat_map(|slot| [0x0400_0059, 0x0020_8e46, slot, 1 + u32::from(slot == 13)])
}

fn sum_constant_lane(lane: u32) -> Vec<u32> {
    let destination = 0x0010_0002 | (0x10 << lane);
    let mut code = vec![0x0500_0036, destination, 0, 0x4001, 0];
    for (slot, register) in (0..14).map(|slot| (slot, 0)).chain([(13, 1)]) {
        code.extend([
            0x0800_0000,
            destination,
            0,
            0x0010_0e46,
            0,
            0x0020_8e46,
            slot,
            register,
        ]);
    }
    code
}

fn constant_to_color(lane: u32) -> [u32; 5] {
    [0x0500_0036, 0x0010_2002 | (0x10 << lane), 1, 0x0010_0e46, 0]
}

#[derive(Clone, Copy)]
enum ExtendedResource {
    Constants,
    Buffer,
    WideBuffer,
    TypedBuffer,
    Texture(u32),
    Multisample(u32),
}

const RAW_T4: [u32; 3] = [0x0300_00a1, 0x0010_7000, 4];
const STRUCTURED_T4: [u32; 4] = [0x0400_00a2, 0x0010_7000, 4, 24];
const TYPED_BUFFER_T4: [u32; 4] = [0x0400_0858, 0x0010_7000, 4, 0x5555];

fn typed_buffer_load(destination: u32, output: u32, element: u32) -> [u32; 10] {
    [
        0x0a00_002d,
        destination,
        output,
        0x0000_4002,
        element,
        0,
        0,
        0,
        0x0010_7006,
        4,
    ]
}

fn raw_load(destination: u32, register: u32, offset: u32) -> [u32; 7] {
    [
        0x0700_00a5,
        destination,
        register,
        0x4001,
        offset,
        0x0010_7e46,
        4,
    ]
}

fn wide_raw_buffers() -> impl Iterator<Item = u32> {
    (0..128).flat_map(|slot| [0x0300_00a1, 0x0010_7000, slot])
}

fn sum_raw_buffer_lane(lane: u32) -> Vec<u32> {
    let destination = 0x0010_0002 | (0x10 << lane);
    let mut words = vec![0x0500_0036, destination, 0, 0x4001, 0];
    for slot in 0..128 {
        let mut load = raw_load(destination, 1, 0);
        load[5] = 0x0010_7006; // read the first word for each written lane
        load[6] = slot;
        words.extend(load);
        words.extend([0x0700_0000, destination, 0, 0x0010_0e46, 0, 0x0010_0e46, 1]);
    }
    words
}

fn structured_load(destination: u32, register: u32, element: u32, offset: u32) -> [u32; 9] {
    [
        0x0900_00a7,
        destination,
        register,
        0x4001,
        element,
        0x4001,
        offset,
        0x0010_7e46,
        4,
    ]
}

fn sample_level(destination: u32) -> [u32; 14] {
    [
        0x0e00_0048,
        destination,
        1,
        0x0000_4002,
        0x3f00_0000,
        0x3f00_0000,
        0,
        0,
        0x0010_7e46,
        4,
        0x0010_6000,
        2,
        0x0000_4001,
        0x3f80_0000,
    ]
}

fn texture_load(destination: u32, output: u32) -> [u32; 10] {
    [
        0x0a00_002d,
        destination,
        output,
        0x0000_4002,
        0,
        0,
        0,
        0,
        0x0010_7e46,
        4,
    ]
}

const TEXTURE_T4: [u32; 4] = [0x0400_1858, 0x0010_7000, 4, 0x5555];
const SAMPLER_S2: [u32; 3] = [0x0300_005a, 0x0010_6000, 2];

fn triangle_tessellation_pair(
    factor: f32,
    primitive_id: bool,
    wide: bool,
    interpolate: bool,
    resource: Option<ExtendedResource>,
    distances: bool,
) -> (Vec<u8>, Vec<u8>) {
    triangle_tessellation_program(
        factor,
        None,
        primitive_id,
        wide,
        interpolate,
        resource,
        if distances {
            DomainOutput::Distances
        } else {
            DomainOutput::Color
        },
    )
}

enum DomainOutput {
    Color,
    Distances,
    Routing { layer: u32, viewport: u32 },
}

fn triangle_tessellation_program(
    factor: f32,
    varying_maximum: Option<f32>,
    primitive_id: bool,
    wide: bool,
    interpolate: bool,
    resource: Option<ExtendedResource>,
    output: DomainOutput,
) -> (Vec<u8>, Vec<u8>) {
    let distances = matches!(output, DomainOutput::Distances);
    let signature = if distances {
        [
            ("SV_Position", 1, 0),
            ("SV_ClipDistance", 2, 1),
            ("SV_CullDistance", 3, 1),
        ]
        .as_slice()
    } else {
        [("SV_Position", 1, 0), ("COLOR", 0, 1)].as_slice()
    };
    let patch = [
        ("SV_TessFactor", 13, 0),
        ("SV_TessFactor", 13, 1),
        ("SV_TessFactor", 13, 2),
        ("SV_InsideTessFactor", 14, 3),
    ];
    let factor = factor.to_bits();
    #[rustfmt::skip]
    let hull = [
        0x0100_0071, // hs_decls
        0x0100_1893, 0x0100_1894, // 3 input and output control points
        0x0100_1095, 0x0100_0896, 0x0100_1897, // triangle, integer, triangle_cw
        0x0100_0072, // hs_control_point_phase
        0x0200_005f, 0x0001_6000, // dcl_input vOutputControlPointID
        0x0500_0061, 0x0020_10f2, 3, 0, 1, // dcl_input_siv v[3][0], position
        0x0400_005f, 0x0020_10f2, 3, 1, // dcl_input v[3][1]
        0x0400_0067, 0x0010_20f2, 0, 1, // dcl_output_siv o0, position
        0x0300_0065, 0x0010_20f2, 1, // dcl_output o1
        0x0200_0068, 1, // dcl_temps 1
        0x0400_0036, 0x0010_0012, 0, 0x0001_6001, // mov r0.x, vOutputControlPointID
        0x0700_0036, 0x0010_20f2, 0, 0x00a0_1e46, 0x0010_000a, 0, 0, // mov o0, v[r0.x][0]
        0x0700_0036, 0x0010_20f2, 1, 0x00a0_1e46, 0x0010_000a, 0, 1, // mov o1, v[r0.x][1]
        0x0100_003e,
        0x0100_0073, // hs_fork_phase
        0x0400_0067, 0x0010_2012, 0, 17, // dcl_output_siv o0.x, finalTriUEq0EdgeTessFactor
        0x0400_0067, 0x0010_2012, 1, 18, // finalTriVEq0EdgeTessFactor
        0x0400_0067, 0x0010_2012, 2, 19, // finalTriWEq0EdgeTessFactor
        0x0400_0067, 0x0010_2012, 3, 20, // finalTriInsideTessFactor
        0x0500_0036, 0x0010_2012, 0, 0x0000_4001, factor,
        0x0500_0036, 0x0010_2012, 1, 0x0000_4001, factor,
        0x0500_0036, 0x0010_2012, 2, 0x0000_4001, factor,
        0x0500_0036, 0x0010_2012, 3, 0x0000_4001, factor,
        0x0100_003e,
    ];
    #[rustfmt::skip]
    let domain_program = [
        0x0100_1893, 0x0100_1095, // 3 control points, triangle
        0x0500_0061, 0x0021_90f2, 3, 0, 1, // dcl_input_siv vcp[3][0], position
        0x0400_005f, 0x0021_90f2, 3, 1, // dcl_input vcp[3][1]
        0x0200_005f, 0x0001_c072, // dcl_input vDomain.xyz
        0x0400_0067, 0x0010_20f2, 0, 1, // dcl_output_siv o0, position
        0x0300_0065, 0x0010_20f2, 1, // dcl_output o1
        0x0200_0068, 1, // dcl_temps 1
        // o0 = vcp[0][0] * u + vcp[1][0] * v + vcp[2][0] * w
        0x0700_0038, 0x0010_00f2, 0, 0x0021_9e46, 0, 0, 0x0001_c00a,
        0x0900_0032, 0x0010_00f2, 0, 0x0021_9e46, 1, 0, 0x0001_c01a, 0x0010_0e46, 0,
        0x0900_0032, 0x0010_20f2, 0, 0x0021_9e46, 2, 0, 0x0001_c02a, 0x0010_0e46, 0,
        // o1 = vcp[0][1] * u + vcp[1][1] * v + vcp[2][1] * w
        0x0700_0038, 0x0010_00f2, 0, 0x0021_9e46, 0, 1, 0x0001_c00a,
        0x0900_0032, 0x0010_00f2, 0, 0x0021_9e46, 1, 1, 0x0001_c01a, 0x0010_0e46, 0,
        0x0900_0032, 0x0010_20f2, 1, 0x0021_9e46, 2, 1, 0x0001_c02a, 0x0010_0e46, 0,
        0x0100_003e,
    ];
    let mut hull = hull.to_vec();
    let mut domain = domain_program.to_vec();
    if let Some(maximum) = varying_maximum {
        let first_factor = hull.len() - 21;
        let mut choose = vec![
            0x0200_005f,
            0x0000_b001, // dcl_input vPrim
            0x0200_0068,
            1, // dcl_temps 1
            0x0600_0001,
            0x0010_0012,
            0,
            0x0000_b001,
            0x4001,
            1, // and r0.x, vPrim, 1
        ];
        for register in 0..4 {
            choose.extend([
                0x0900_0037,
                0x0010_2012,
                register,
                0x0010_000a,
                0,
                0x4001,
                0,
                0x4001,
                factor,
            ]);
        }
        let last = hull.len() - 1;
        hull.splice(first_factor..last, choose);
        hull.splice(6..6, [0x0200_0098, maximum.to_bits()]); // dcl_hs_max_tessfactor
    }
    if distances {
        for (code, input) in [(&mut hull, 0x0020_1002), (&mut domain, 0x0021_9002)] {
            let i = code
                .windows(4)
                .position(|words| words == [0x0400_005f, input | 0xf0, 3, 1])
                .unwrap();
            code.splice(
                i..i + 4,
                [
                    0x0500_0061,
                    input | 0x30,
                    3,
                    1,
                    2,
                    0x0500_0061,
                    input | 0xc0,
                    3,
                    1,
                    3,
                ],
            );
            let o = code
                .windows(3)
                .position(|words| words == [0x0300_0065, 0x0010_20f2, 1])
                .unwrap();
            code.splice(
                o..o + 3,
                [
                    0x0400_0067,
                    0x0010_2032,
                    1,
                    2,
                    0x0400_0067,
                    0x0010_20c2,
                    1,
                    3,
                ],
            );
        }
    }
    if let Some(resource) = resource {
        let color = hull
            .windows(3)
            .position(|words| words == [0x0700_0036, 0x0010_20f2, 1])
            .unwrap();
        match resource {
            ExtendedResource::Constants => {
                hull.splice(
                    color + 7..color + 7,
                    sum_constant_lane(1).into_iter().chain(constant_to_color(1)),
                );
            }
            ExtendedResource::Texture(_) => {
                hull.splice(color..color + 7, sample_level(0x0010_20f2));
            }
            ExtendedResource::Buffer => {
                hull.splice(color..color + 7, structured_load(0x0010_20f2, 1, 0, 4));
            }
            ExtendedResource::WideBuffer => {
                hull.splice(
                    color + 7..color + 7,
                    sum_raw_buffer_lane(1)
                        .into_iter()
                        .chain(constant_to_color(1)),
                );
            }
            ExtendedResource::Multisample(_) => unreachable!(),
            ExtendedResource::TypedBuffer => {
                hull.splice(color + 7..color + 7, typed_buffer_load(0x0010_2022, 1, 0));
            }
        }
        let factor = hull
            .windows(3)
            .position(|words| words == [0x0500_0036, 0x0010_2012, 0])
            .unwrap();
        match resource {
            ExtendedResource::Constants => {
                // First edge factor comes from cb13[0].x instead of the immediate default.
                hull.splice(
                    factor..factor + 5,
                    [0x0600_0036, 0x0010_2012, 0, 0x0020_8006, 13, 0],
                );
                hull.splice(6..6, extended_constants());
                domain.splice(2..2, extended_constants());
                let ret = domain.len() - 1;
                domain.splice(
                    ret..ret,
                    sum_constant_lane(0).into_iter().chain(constant_to_color(0)),
                );
            }
            ExtendedResource::Texture(_) => {
                hull.splice(factor..factor + 5, texture_load(0x0010_2012, 0));
                hull.splice(6..6, TEXTURE_T4.into_iter().chain(SAMPLER_S2));
                domain.splice(2..2, TEXTURE_T4);
                let ret = domain.len() - 1;
                domain.splice(ret..ret, texture_load(0x0010_2012, 1));
            }
            ExtendedResource::Buffer => {
                hull.splice(factor..factor + 5, structured_load(0x0010_2012, 0, 1, 20));
                hull.splice(6..6, STRUCTURED_T4);
                domain.splice(2..2, RAW_T4);
                let ret = domain.len() - 1;
                // Red comes from the view, and an out-of-view access sets blue to zero.
                domain.splice(
                    ret..ret,
                    raw_load(0x0010_2012, 1, 4)
                        .into_iter()
                        .chain(raw_load(0x0010_2042, 1, 28)),
                );
            }
            ExtendedResource::WideBuffer => {
                for program in [&mut hull, &mut domain] {
                    let temps = program
                        .iter()
                        .position(|&token| token == 0x0200_0068)
                        .unwrap();
                    program[temps + 1] = 2;
                }
                hull.splice(6..6, wide_raw_buffers());
                domain.splice(2..2, wide_raw_buffers());
                let end = domain.len() - 1;
                domain.splice(
                    end..end,
                    sum_raw_buffer_lane(0)
                        .into_iter()
                        .chain(constant_to_color(0)),
                );
            }
            ExtendedResource::Multisample(_) => unreachable!(),
            ExtendedResource::TypedBuffer => {
                hull.splice(factor..factor + 5, typed_buffer_load(0x0010_2012, 0, 1));
                hull.splice(6..6, TYPED_BUFFER_T4);
                domain.splice(2..2, TYPED_BUFFER_T4);
                let ret = domain.len() - 1;
                domain.splice(
                    ret..ret,
                    typed_buffer_load(0x0010_2012, 1, 0)
                        .into_iter()
                        .chain(typed_buffer_load(0x0010_2042, 1, 7)),
                );
            }
        }
    }
    if primitive_id {
        domain.splice(2..2, [0x0200_005f, 0x0000_b001]); // dcl_input vPrim
        let ret = domain.len() - 1;
        domain.splice(ret..ret, [0x0400_0056, 0x0010_2082, 1, 0x0000_b001]); // utof o1.w, vPrim
    }
    if interpolate {
        let position_write = domain
            .windows(3)
            .position(|group| group == [0x0900_0032, 0x0010_20f2, 0])
            .unwrap();
        domain[position_write + 1] = 0x0010_00f2;
        let after = position_write + 9;
        domain.splice(
            after..after,
            [
                0x0600_0000,
                0x0010_0082,
                0,
                0x0010_003a,
                0,
                0x0001_c00a, // add r0.w, r0.w, vDomain.x
                0x0500_0036,
                0x0010_20f2,
                0,
                0x0010_0e46,
                0, // mov o0, r0
            ],
        );
    }
    let names: Vec<_> = if wide {
        (1..32).map(|slot| format!("VARY{slot}")).collect()
    } else {
        Vec::new()
    };
    let mut outputs = signature.to_vec();
    if let DomainOutput::Routing { layer, viewport } = output {
        outputs.extend([
            ("SV_RenderTargetArrayIndex", 4, 2),
            ("SV_ViewportArrayIndex", 5, 3),
        ]);
        let first_instruction = domain.iter().position(|&word| word == 0x0700_0038).unwrap();
        #[rustfmt::skip]
        domain.splice(first_instruction..first_instruction,
            [0x0400_0067, 0x0010_2012, 2, 4, 0x0400_0067, 0x0010_2012, 3, 5]);
        let ret = domain.len() - 1;
        #[rustfmt::skip]
        domain.splice(ret..ret, [
            0x0500_0036, 0x0010_2012, 2, 0x4001, layer,
            0x0500_0036, 0x0010_2012, 3, 0x4001, viewport,
        ]);
    }
    if wide {
        outputs.truncate(1);
        outputs.extend(
            names
                .iter()
                .zip(1..)
                .map(|(name, slot)| (name.as_str(), 0, slot)),
        );
        let mut declarations = Vec::new();
        let mut writes = Vec::new();
        for slot in 2..32 {
            declarations.extend([0x0300_0065, 0x0010_20f2, slot]);
            writes.extend([
                0x0800_0036,
                0x0010_20f2,
                slot,
                0x0000_4002,
                (1f32 / 64.).to_bits(),
                (1f32 / 128.).to_bits(),
                (1f32 / 256.).to_bits(),
                0,
            ]);
        }
        let first_instruction = domain.iter().position(|&word| word == 0x0700_0038).unwrap();
        domain.splice(first_instruction..first_instruction, declarations);
        if interpolate {
            writes.extend([
                0x0400_0036,
                0x0010_2012,
                1,
                0x0001_c00a, // mov o1.x, vDomain.x
                0x0400_0036,
                0x0010_2012,
                2,
                0x0001_c00a, // mov o2.x, vDomain.x
            ]);
        }
        let ret = domain.len() - 1;
        domain.splice(ret..ret, writes);
    }
    (
        shader_with_patch(0x0003_0050, signature, signature, &patch, &hull),
        shader_with_patch(0x0004_0050, signature, &outputs, &patch, &domain),
    )
}

#[allow(dead_code)]
pub fn pixel_buffer_counter_shader(consume: bool) -> Vec<u8> {
    #[rustfmt::skip]
    let mut instructions = vec![
        0x0400_009e, 0x0011_e000, 1, 4, // dcl_uav_structured u1, stride 4
        0x0200_0068, 2,
        0x0500_00b2 + u32::from(consume), 0x0010_0012, 0, 0x0011_e000, 1,
    ];
    if consume {
        #[rustfmt::skip]
        instructions.extend([
            0x0900_00a7, 0x0010_0012, 1, 0x0010_000a, 0, 0x0000_4001, 0, 0x0011_e006, 1,
            0x0900_00a8, 0x0011_e012, 1, 0x0000_4001, 0, 0x0000_4001, 0, 0x0010_000a, 1,
        ]);
    } else {
        #[rustfmt::skip]
        instructions.extend([
            0x0900_00a8, 0x0011_e012, 1, 0x0010_000a, 0, 0x0000_4001, 0, 0x0000_4001, 0x1234_5678,
        ]);
    }
    instructions.push(0x0100_003e);
    shader(0x50, &[], &[], &instructions)
}

#[allow(dead_code)]
pub fn compute_counter_shader(order_preserving: bool, consume: bool) -> Vec<u8> {
    let mut instructions = vec![
        0x0400_009e | (u32::from(order_preserving) << 23),
        0x0011_e000,
        0,
        4,
        0x0400_009e,
        0x0011_e000,
        1,
        4,
        0x0200_0068,
        2,
        0x0400_009b,
        1,
        1,
        1,
        0x0500_00b2 + u32::from(consume),
        0x0010_0012,
        0,
        0x0011_e000,
        0,
    ];
    if consume {
        // Load the element at the decremented index into the separate output UAV.
        instructions.extend([
            0x0900_00a7,
            0x0010_0012,
            1,
            0x0010_000a,
            0,
            0x0000_4001,
            0,
            0x0011_e006,
            0,
            0x0900_00a8,
            0x0011_e012,
            1,
            0x0000_4001,
            0,
            0x0000_4001,
            0,
            0x0010_000a,
            1,
        ]);
    } else {
        // Store a marker at the allocated index.
        instructions.extend([
            0x0900_00a8,
            0x0011_e012,
            0,
            0x0010_000a,
            0,
            0x0000_4001,
            0,
            0x0000_4001,
            42,
        ]);
    }
    instructions.push(0x0100_003e);
    shader(0x0005_0050, &[], &[], &instructions)
}

#[allow(dead_code)]
pub fn tessellated_triangle_geometry_shader() -> Vec<u8> {
    control_point_geometry_shader(3, 3, None)
}

#[allow(dead_code)]
pub fn geometry_shader_for_patch(rows: u32) -> Vec<u8> {
    control_point_geometry_shader(rows, 7 + rows, None)
}

#[allow(dead_code)]
pub fn sampled_geometry_shader() -> Vec<u8> {
    control_point_geometry_shader(3, 3, Some(ExtendedResource::Texture(1)))
}

#[allow(dead_code)]
pub fn wide_geometry_texture_shader() -> Vec<u8> {
    control_point_geometry_shader(3, 3, Some(ExtendedResource::Texture(128)))
}

#[allow(dead_code)]
pub fn multisampled_geometry_shader(samples: u32) -> Vec<u8> {
    control_point_geometry_shader(3, 3, Some(ExtendedResource::Multisample(samples)))
}

#[allow(dead_code)]
pub fn multisampled_vertex_shader(samples: u32) -> Vec<u8> {
    #[rustfmt::skip]
    let program = [
        0x0400_2058 | samples << 16, 0x0010_7000, 4, 0x5555,
        0x0300_005f, 0x0010_10f2, 0,
        0x0400_0067, 0x0010_20f2, 0, 1,
        0x0300_0065, 0x0010_20f2, 1,
        0x0500_0036, 0x0010_20f2, 0, 0x0010_1e46, 0,
        0x0c00_002e, 0x0010_20f2, 1, 0x4002, 0, 0, 0, 0,
        0x0010_7e46, 4, 0x4001, 2,
        0x0100_003e,
    ];
    shader(
        0x0001_0050,
        &[("POSITION", 0, 0)],
        &[("SV_Position", 1, 0), ("COLOR", 0, 1)],
        &program,
    )
}

#[allow(dead_code)]
pub fn compute_ms_load_shader(samples: u32, sample: u32) -> Vec<u8> {
    compute_typed_ms_load_shader(samples, sample, 0x5555)
}

#[allow(dead_code)]
pub fn compute_typed_ms_load_shader(samples: u32, sample: u32, component: u32) -> Vec<u8> {
    #[rustfmt::skip]
    let program = [
        0x0400_2058 | samples << 16, 0x0010_7000, 4, component,
        0x0400_009e, 0x0011_e000, 0, 16, // dcl_uav_structured u0, stride=16
        0x0200_0068, 1,
        0x0400_009b, 1, 1, 1,
        0x0c00_002e, 0x0010_00f2, 0, 0x4002, 0, 0, 0, 0,
        0x0010_7e46, 4, 0x4001, sample,
        0x0900_00a8, 0x0011_e0f2, 0, 0x4001, 0, 0x4001, 0, 0x0010_0e46, 0,
        0x0100_003e,
    ];
    shader(0x0005_0050, &[], &[], &program)
}

#[allow(dead_code)]
pub fn compute_ms_query_shader(array: bool, sample: u32) -> Vec<u8> {
    let dimension = if array { 9 } else { 4 };
    #[rustfmt::skip]
    let mut program = vec![
        0x0400_0058 | dimension << 11, 0x0010_7000, 4, 0x5555,
        0x0400_009e, 0x0011_e000, 0, 16,
        0x0200_0068, 1,
        0x0400_009b, 1, 1, 1,
    ];
    for (index, (opcode, swizzle, sample)) in [
        (111 | 0x800, 0xe4, None),
        (111, 0xb1, None),
        (110, 0xe4, Some(sample)),
        (110, 0xe4, Some(u32::MAX)),
    ]
    .into_iter()
    .enumerate()
    {
        let length = if sample.is_some() { 7 } else { 5 };
        program.extend([
            length << 24 | opcode,
            0x0010_00f2,
            0,
            0x0010_7006 | swizzle << 4,
            4,
        ]);
        if let Some(sample) = sample {
            program.extend([0x4001, sample]);
        }
        program.extend([
            0x0900_00a8,
            0x0011_e0f2,
            0,
            0x4001,
            index as u32,
            0x4001,
            0,
            0x0010_0e46,
            0,
        ]);
    }
    program.push(0x0100_003e);
    shader(0x0005_0050, &[], &[], &program)
}

#[allow(dead_code)]
pub fn raster_sample_query_shader(sample: u32) -> Vec<u8> {
    #[rustfmt::skip]
    let program = [
        0x0300_0065, 0x0010_20f2, 0,
        0x0400_006f, 0x0010_2012, 0, 0x0000_ee46,
        0x0600_006e, 0x0010_2062, 0, 0x0000_ed06, 0x4001, sample,
        0x0500_0036, 0x0010_2082, 0, 0x4001, 1f32.to_bits(),
        0x0100_003e,
    ];
    shader(0x0000_0050, &[], &[("SV_Target", 0, 0)], &program)
}

#[allow(dead_code)]
pub fn pull_interpolation_vertex_shader() -> Vec<u8> {
    #[rustfmt::skip]
    let code = [
        0x0300_005f, 0x0010_10f2, 0,
        0x0300_005f, 0x0010_10f2, 1,
        0x0400_0067, 0x0010_20f2, 0, 1,
        0x0300_0065, 0x0010_20f2, 1,
        0x0300_0065, 0x0010_20f2, 2,
        0x0500_0036, 0x0010_20f2, 0, 0x0010_1e46, 0,
        0x0500_0036, 0x0010_20f2, 1, 0x0010_1e46, 1,
        0x0500_0036, 0x0010_20f2, 2, 0x0010_1e46, 1,
        0x0100_003e,
    ];
    shader(
        0x0001_0050,
        &[("POSITION", 0, 0), ("COLOR", 0, 1)],
        &[("SV_Position", 1, 0), ("COLOR", 0, 1), ("EXTRA", 0, 2)],
        &code,
    )
}

#[allow(dead_code)]
pub fn pull_interpolation_pixel_shader(mode: u32, relative: bool, quad: bool) -> Vec<u8> {
    #[rustfmt::skip]
    let mut code = vec![
        0x0300_0062 | mode << 11, 0x0010_10f2, 1,
        0x0300_0065, 0x0010_20f2, 0,
        0x0200_0068, 2,
    ];
    let mut inputs = vec![("COLOR", 0, 1)];
    if relative {
        code.splice(
            3..3,
            [
                0x0300_0062 | mode << 11,
                0x0010_10f2,
                2,
                0x0400_005b,
                0x0010_10f2,
                1,
                2,
            ],
        );
        code.extend([0x0500_0036, 0x0010_0012, 0, 0x4001, 1]);
        inputs.push(("EXTRA", 0, 2));
    }
    let input: &[u32] = if relative {
        &[0x00d0_100a, 1, 0x0010_000a, 0]
    } else {
        &[0x0010_100a, 1]
    };
    for (opcode, dest_mask, other) in [
        (204, 1, &[0x4001, 0][..]),
        (203, 2, &[0x4002, 25, 0, 0, 0]),
        (205, 4, &[][..]),
    ] {
        code.extend([
            ((3 + input.len() + other.len()) as u32) << 24 | opcode,
            0x0010_0002 | dest_mask << 4,
            1,
        ]);
        code.extend_from_slice(input);
        code.extend_from_slice(other);
    }
    code.extend(if quad {
        [0x0500_007a, 0x0010_0082, 1, 0x0010_000a, 1]
    } else {
        [0x0500_0036, 0x0010_0082, 1, 0x4001, 1f32.to_bits()]
    });
    code.extend([0x0500_0036, 0x0010_20f2, 0, 0x0010_0e46, 1, 0x0100_003e]);
    shader(0x0000_0050, &inputs, &[("SV_Target", 0, 0)], &code)
}

#[allow(dead_code)]
pub fn constant_geometry_shader() -> Vec<u8> {
    control_point_geometry_shader(3, 3, Some(ExtendedResource::Constants))
}

#[allow(dead_code)]
pub fn constant_vertex_to_geometry_shader() -> Vec<u8> {
    let mut code: Vec<_> = extended_constants().collect();
    code.extend([
        0x0400_0067,
        0x0010_20f2,
        0,
        1, // dcl_output_siv o0, position
        0x0300_0065,
        0x0010_20f2,
        1, // dcl_output o1, color
        0x0200_0068,
        1, // dcl_temps 1
        0x0800_0036,
        0x0010_20f2,
        0,
        0x4002,
        0,
        0,
        0,
        1f32.to_bits(),
        0x0800_0036,
        0x0010_20f2,
        1,
        0x4002,
        0,
        0,
        0,
        1f32.to_bits(),
    ]);
    code.extend(sum_constant_lane(0));
    code.extend(constant_to_color(0));
    code.push(0x0100_003e);
    shader(
        0x0001_0050,
        &[],
        &[("SV_Position", 1, 0), ("COLOR", 0, 1)],
        &code,
    )
}

#[allow(dead_code)]
pub fn buffer_geometry_shader() -> Vec<u8> {
    control_point_geometry_shader(3, 3, Some(ExtendedResource::Buffer))
}

#[allow(dead_code)]
pub fn typed_buffer_geometry_shader() -> Vec<u8> {
    control_point_geometry_shader(3, 3, Some(ExtendedResource::TypedBuffer))
}

#[allow(dead_code)]
pub fn wide_buffer_geometry_shader() -> Vec<u8> {
    control_point_geometry_shader(3, 3, Some(ExtendedResource::WideBuffer))
}

fn control_point_geometry_shader(
    rows: u32,
    primitive: u32,
    resource: Option<ExtendedResource>,
) -> Vec<u8> {
    #[rustfmt::skip]
    let mut program = vec![
        0x0100_005d | (primitive << 11), // dcl_input_primitive triangle or patch
        0x0100_285c, // dcl_output_topology trianglestrip
        0x0200_005e, 3, // dcl_maxOutputVertexCount
        0x0500_0061, 0x0020_10f2, rows, 0, 1, // dcl_input_siv v[rows][0], position
        0x0400_005f, 0x0020_10f2, rows, 1, // dcl_input v[rows][1]
        0x0200_005f, 0x0000_b001, // dcl_input vPrim
        0x0400_0067, 0x0010_20f2, 0, 1, // dcl_output_siv o0, position
        0x0300_0065, 0x0010_20f2, 1, // dcl_output o1
    ];
    match resource {
        Some(ExtendedResource::Constants) => {
            program.extend(extended_constants());
            program.extend([0x0200_0068, 1]);
            program.extend(sum_constant_lane(2));
        }
        Some(ExtendedResource::Texture(1)) => {
            program.extend(TEXTURE_T4);
            program.extend(SAMPLER_S2);
        }
        Some(ExtendedResource::Texture(count)) => {
            for slot in 0..count {
                let [opcode, operand, _, component] = TEXTURE_T4;
                program.extend([opcode, operand, slot, component]);
            }
            program.extend([0x0200_0068, 2]);
            program.extend([0x0500_0036, 0x0010_0042, 0, 0x4001, 0]); // mov r0.z, 0
            for slot in 0..count {
                let mut load = texture_load(0x0010_0042, 1);
                load[9] = slot;
                program.extend(load);
                program.extend([0x0700_0000, 0x0010_0042, 0, 0x0010_0e46, 0, 0x0010_0e46, 1]);
            }
        }
        Some(ExtendedResource::Buffer) => program.extend(STRUCTURED_T4),
        Some(ExtendedResource::WideBuffer) => {
            program.extend(wide_raw_buffers());
            program.extend([0x0200_0068, 2]);
            program.extend(sum_raw_buffer_lane(2));
        }
        Some(ExtendedResource::Multisample(samples)) => {
            program.extend([0x0400_2058 | samples << 16, 0x0010_7000, 4, 0x5555]);
        }
        Some(ExtendedResource::TypedBuffer) => program.extend(TYPED_BUFFER_T4),
        None => {}
    }
    for vertex in [0, 1, rows - 1] {
        program.extend([
            0x0600_0036,
            0x0010_20f2,
            0,
            0x0020_1e46,
            vertex,
            0,
            0x0600_0036,
            0x0010_2072,
            1,
            0x0020_1e46,
            vertex,
            1,
            0x0400_0056,
            0x0010_2082,
            1,
            0x0000_b001,
        ]);
        match resource {
            Some(ExtendedResource::Constants) => program.extend(constant_to_color(2)),
            Some(ExtendedResource::Texture(1)) => program.extend(sample_level(0x0010_2042)),
            Some(ExtendedResource::Texture(_)) => program.extend(constant_to_color(2)),
            Some(ExtendedResource::Buffer) => program.extend(structured_load(0x0010_2042, 1, 0, 4)),
            Some(ExtendedResource::WideBuffer) => program.extend(constant_to_color(2)),
            Some(ExtendedResource::Multisample(_)) => program.extend([
                0x0c00_002e,
                0x0010_2042,
                1,
                0x4002,
                0,
                0,
                0,
                0,
                0x0010_7006,
                4,
                0x4001,
                2, // ld_ms o1.z, l(0,0,0,0), t4.xxxx, sample2
            ]),
            Some(ExtendedResource::TypedBuffer) => {
                program.extend(typed_buffer_load(0x0010_2042, 1, 0))
            }
            None => {}
        }
        program.push(0x0100_0013);
    }
    program.push(0x0100_003e);
    let signature = [("SV_Position", 1, 0), ("COLOR", 0, 1)];
    shader(0x0002_0050, &signature, &signature, &program)
}

#[allow(dead_code)]
pub fn full_graphics_constants() -> (Vec<u8>, Vec<u8>) {
    fn program(vertex: bool) -> Vec<u32> {
        let mut instructions = Vec::new();
        for slot in 0..14 {
            instructions.extend([0x0400_0059, 0x0020_8e46, slot, 1]); // dcl_constantbuffer
        }
        instructions.extend([0x0200_0068, 1]); // dcl_temps
        if vertex {
            instructions.extend([
                0x0300_005f,
                0x0010_10f2,
                0, // dcl_input v0
                0x0400_0067,
                0x0010_20f2,
                0,
                1, // dcl_output_siv o0, position
                0x0300_0065,
                0x0010_20f2,
                1, // dcl_output o1, color
                0x0500_0036,
                0x0010_20f2,
                0,
                0x0010_1e46,
                0, // mov o0, v0
                0x0600_0036,
                0x0010_00f2,
                0,
                0x0020_8e46,
                0,
                0, // mov r0, cb0[0]
            ]);
        } else {
            instructions.extend([
                0x0300_1062,
                0x0010_10f2,
                1, // dcl_input_ps linear v1
                0x0300_0065,
                0x0010_20f2,
                0, // dcl_output o0
                0x0500_0036,
                0x0010_00f2,
                0,
                0x0010_1e46,
                1, // mov r0, v1
            ]);
        }
        for slot in u32::from(vertex)..14 {
            instructions.extend([
                0x0800_0000,
                0x0010_00f2,
                0,
                0x0010_0e46,
                0,
                0x0020_8e46,
                slot,
                0,
            ]); // add r0, r0, cbN[0]
        }
        instructions.extend([
            0x0500_0036,
            0x0010_20f2,
            u32::from(vertex),
            0x0010_0e46,
            0,
            0x0100_003e,
        ]);
        instructions
    }
    (
        shader(
            0x0001_0050,
            &[("POSITION", 0, 0)],
            &[("SV_Position", 1, 0), ("COLOR", 0, 1)],
            &program(true),
        ),
        shader(
            0x0000_0050,
            &[("COLOR", 0, 1)],
            &[("SV_Target", 0, 0)],
            &program(false),
        ),
    )
}

#[allow(dead_code)]
pub fn interpolation_mrt_pixel_shader(count: u32) -> Vec<u8> {
    assert!((2..32).contains(&count));
    let names: Vec<_> = (1..=count).map(|index| format!("VARY{index}")).collect();
    let inputs: Vec<_> = names
        .iter()
        .zip(1..)
        .map(|(name, index)| (name.as_str(), 0, index))
        .collect();
    let mut pixel = Vec::new();
    for slot in 1..=count {
        let mode = if slot == 2 { 4 } else { 2 };
        pixel.extend([0x0300_0062 | (mode << 11), 0x0010_10f2, slot]);
    }
    #[rustfmt::skip]
    pixel.extend([
        0x0300_0065, 0x0010_20f2, 0,
        0x0300_0065, 0x0010_20f2, 1,
        0x0200_0068, 1,
        0x0500_0036, 0x0010_2012, 0, 0x0010_100a, 1, // mov o0.x, v1.x (perspective)
        0x0500_0036, 0x0010_2022, 0, 0x0010_100a, 2, // mov o0.y, v2.x (affine)
        0x0800_0036, 0x0010_20c2, 0, 0x0000_4002, 0, 0, 0, 0x3f80_0000,
        0x0500_0036, 0x0010_00f2, 0, 0x0000_4001, 0,
    ]);
    for slot in 3..=count {
        pixel.extend([
            0x0700_0000,
            0x0010_00f2,
            0,
            0x0010_0e46,
            0,
            0x0010_1e46,
            slot,
        ]);
    }
    pixel.extend([
        0x0500_0036,
        0x0010_2072,
        1,
        0x0010_0e46,
        0,
        0x0500_0036,
        0x0010_2082,
        1,
        0x0000_4001,
        0x3f80_0000,
        0x0100_003e,
    ]);
    shader(
        0x50,
        &inputs,
        &[("SV_Target", 64, 0), ("SV_Target", 64, 1)],
        &pixel,
    )
}

#[allow(dead_code)]
pub fn local_texture_swap_shader() -> Vec<u8> {
    // Each thread swaps red and green at its own pixel.
    #[rustfmt::skip]
    let instructions = [
        0x0400_1858, 0x0010_7000, 0, 0x5555, // Texture2D<float4> t0
        0x0400_189c, 0x0011_e000, 0, 0x5555, // RWTexture2D<float4> u0
        0x0200_005f, 0x0002_0032, // vThreadID.xy
        0x0200_0068, 2,
        0x0400_009b, 1, 1, 1,
        0x0800_0036, 0x0010_00f2, 0, 0x4002, 0, 0, 0, 0,
        0x0400_0036, 0x0010_0032, 0, 0x0002_0e46,
        0x0700_002d, 0x0010_00f2, 1, 0x0010_0e46, 0, 0x0010_7e46, 0,
        0x0700_00a4, 0x0011_e0f2, 0, 0x0010_0e46, 0, 0x0010_0e16, 1,
        0x0100_003e,
    ];
    shader(0x0005_0050, &[], &[], &instructions)
}

#[allow(dead_code)]
pub fn compute_texture_shader(sample: bool) -> Vec<u8> {
    compute_texture_shader_at(sample, [0; 4])
}

#[allow(dead_code)]
pub fn compute_texture_load_at(address: [u32; 4]) -> Vec<u8> {
    compute_texture_shader_at(false, address)
}

fn compute_texture_shader_at(sample: bool, address: [u32; 4]) -> Vec<u8> {
    let mut instructions = vec![
        0x0400_009e,
        0x0011_e000,
        0,
        16, // structured u0, stride 16
        0x0400_1858,
        0x0010_7000,
        4,
        0x5555, // texture2D<float4> t4
        0x0200_0068,
        1, // one temp
        0x0400_009b,
        1,
        1,
        1,
    ];
    if sample {
        instructions.extend([
            0x0300_005a,
            0x0010_6000,
            2, // sampler s2
            0x0e00_0048,
            0x0010_00f2,
            0,
            0x0000_4002,
            0x3f00_0000,
            0x3f00_0000,
            0,
            0,
            0x0010_7e46,
            4,
            0x0010_6000,
            2,
            0x0000_4001,
            0,
        ]);
    } else {
        instructions.extend([
            0x0a00_002d,
            0x0010_00f2,
            0,
            0x0000_4002,
            address[0],
            address[1],
            address[2],
            address[3],
            0x0010_7e46,
            4,
        ]);
    }
    instructions.extend([
        0x0900_00a8,
        0x0011_e0f2,
        0,
        0x0000_4001,
        0,
        0x0000_4001,
        0,
        0x0010_0e46,
        0,
        0x0100_003e,
    ]);
    shader(0x0005_0050, &[], &[], &instructions)
}

#[allow(dead_code)]
pub fn compute_full_texture_file_shader() -> Vec<u8> {
    #[rustfmt::skip]
    let mut words = vec![
        0x0400_009e, 0x0011_e000, 0, 16,
        0x0300_005a, 0x0010_6000, 2,
        0x0200_0068, 1,
        0x0400_009b, 1, 1, 1,
    ];
    for slot in 0..128 {
        let control = if slot == 126 {
            8 << 11 | 0x58
        } else {
            3 << 11 | 0x58
        };
        let component = if slot < 124 { 0x4444 } else { 0x5555 };
        words.extend([0x0400_0000 | control, 0x0010_7000, slot, component]);
    }
    for slot in 0..128 {
        match slot {
            124 => words.extend([
                0x0e00_0048,
                0x0010_00f2,
                0,
                0x0000_4002,
                0.5f32.to_bits(),
                0.5f32.to_bits(),
                0,
                0,
                0x0010_7e46,
                slot,
                0x0010_6000,
                2,
                0x0000_4001,
                1f32.to_bits(),
            ]),
            125 => words.extend([
                0x0700_103d,
                0x0010_00f2,
                0,
                0x0000_4001,
                1,
                0x0010_7e46,
                slot,
            ]),
            _ => words.extend([
                0x0a00_002d,
                0x0010_00f2,
                0,
                0x0000_4002,
                0,
                0,
                u32::from(slot == 126),
                0,
                0x0010_7e46,
                slot,
            ]),
        }
        words.extend([
            0x0900_00a8,
            0x0011_e0f2,
            0,
            0x0000_4001,
            slot,
            0x0000_4001,
            0,
            0x0010_0e46,
            0,
        ]);
    }
    words.push(0x0100_003e);
    shader(0x0005_0050, &[], &[], &words)
}

#[allow(dead_code)]
pub fn typed_buffer_raster_shaders() -> (Vec<u8>, Vec<u8>) {
    raster_buffer_shaders(false)
}

#[allow(dead_code)]
pub fn raw_structured_raster_shaders() -> (Vec<u8>, Vec<u8>) {
    raster_buffer_shaders(true)
}

fn raster_buffer_shaders(raw_structured: bool) -> (Vec<u8>, Vec<u8>) {
    let mut vs = if raw_structured {
        vec![0x0300_00a1, 0x0010_7000, 0] // ByteAddressBuffer t0
    } else {
        vec![0x0400_0858, 0x0010_7000, 0, 0x5555] // Buffer<float> t0
    };
    #[rustfmt::skip]
    vs.extend([
        0x0300_005f, 0x0010_10f2, 0, // dcl_input v0
        0x0400_0067, 0x0010_20f2, 0, 1, // position
        0x0300_0065, 0x0010_20f2, 1, // color
        0x0500_0036, 0x0010_20f2, 0, 0x0010_1e46, 0,
        0x0800_0036, 0x0010_20f2, 1, 0x0000_4002, 0, 0, 0, 0x3f80_0000,
    ]);
    if raw_structured {
        vs.extend([0x0700_00a5, 0x0010_2012, 1, 0x4001, 4, 0x0010_7006, 0]);
    } else {
        vs.extend([
            0x0a00_002d,
            0x0010_2012,
            1,
            0x4002,
            1,
            0,
            0,
            0,
            0x0010_7006,
            0,
        ]);
    }
    vs.push(0x0100_003e);
    let mut ps = if raw_structured {
        vec![0x0400_00a2, 0x0010_7000, 0, 8] // StructuredBuffer<float2> t0
    } else {
        vec![0x0400_0858, 0x0010_7000, 0, 0x5555] // Independent Buffer<float> t0
    };
    #[rustfmt::skip]
    ps.extend([
        0x0300_1062, 0x0010_10f2, 1,
        0x0300_0065, 0x0010_20f2, 0,
        0x0500_0036, 0x0010_20f2, 0, 0x0010_1e46, 1,
    ]);
    if raw_structured {
        ps.extend([
            0x0900_00a7,
            0x0010_2022,
            0,
            0x4001,
            1,
            0x4001,
            4,
            0x0010_7006,
            0,
        ]);
    } else {
        ps.extend([
            0x0a00_002d,
            0x0010_2022,
            0,
            0x4002,
            1,
            0,
            0,
            0,
            0x0010_7006,
            0,
        ]);
    }
    ps.push(0x0100_003e);
    let varyings = [("SV_Position", 1, 0), ("COLOR", 0, 1)];
    (
        shader(0x0001_0050, &[("POSITION", 0, 0)], &varyings, &vs),
        shader(0x50, &varyings, &[("SV_Target", 64, 0)], &ps),
    )
}

#[allow(dead_code)]
pub fn compute_buffer_dimensions_shader() -> Vec<u8> {
    #[rustfmt::skip]
    let instructions = [
        0x0300_00a1, 0x0010_7000, 2, // raw t2
        0x0400_00a2, 0x0010_7000, 3, 12, // structured t3
        0x0400_0858, 0x0010_7000, 4, 0x4444, // typed t4
        0x0400_089c, 0x0011_e000, 0, 0x4444, // typed u0
        0x0200_0068, 2,
        0x0400_009b, 1, 1, 1,
        0x0500_0079, 0x0010_00f2, 0, 0x0010_7000, 2, // count in every lane
        0x0500_0079, 0x0010_0012, 1, 0x0010_7e46, 3,
        0x0500_0079, 0x0010_0022, 1, 0x0010_7ff6, 4,
        0x0500_0079, 0x0010_0042, 1, 0x0011_e006, 0,
        0x8600_0079, 2 | (11 << 6), 0x0010_0082, 1, 0x0010_7006, 2,
        0x0a00_00a4, 0x0011_e0f2, 0, 0x4002, 0, 0, 0, 0, 0x0010_0e46, 0,
        0x0a00_00a4, 0x0011_e0f2, 0, 0x4002, 1, 0, 0, 0, 0x0010_0e46, 1,
        0x0100_003e,
    ];
    shader(0x0005_0050, &[], &[], &instructions)
}

#[allow(dead_code)]
pub fn compute_typed_buffer_shader() -> Vec<u8> {
    #[rustfmt::skip]
    let instructions = [
        0x0400_0858, 0x0010_7000, 4, 0x4444, // Buffer<uint> t4
        0x0400_089c, 0x0011_e000, 0, 0x4444, // RWBuffer<uint> u0
        0x0200_0068, 1,
        0x0400_009b, 1, 1, 1,
        0x0a00_002d, 0x0010_00f2, 0, 0x0000_4002, 1, 0, 0, 0, 0x0010_7e46, 4,
        0x0a00_00a4, 0x0011_e0f2, 0, 0x0000_4002, 1, 0, 0, 0, 0x0010_0e46, 0,
        // Bound OOB u0 returns implicit alpha 1 in the missing lane.
        0x0a00_00a3, 0x0010_00f2, 0, 0x0000_4002, 40, 0, 0, 0, 0x0011_eff6, 0,
        0x0a00_00a4, 0x0011_e0f2, 0, 0x0000_4002, 0, 0, 0, 0, 0x0010_0e46, 0,
        0x0100_003e,
    ];
    shader(0x0005_0050, &[], &[], &instructions)
}

#[allow(dead_code)]
pub fn compute_packed_buffer_shader() -> Vec<u8> {
    #[rustfmt::skip]
    let mut instructions = vec![
        0x0400_0858, 0x0010_7000, 2, 0x3333, // Buffer<int> t2
        0x0400_0858, 0x0010_7000, 3, 0x4444, // Buffer<uint2> t3
        0x0400_0858, 0x0010_7000, 4, 0x5555, // Buffer<float> t4
        0x0400_089c, 0x0011_e000, 0, 0x4444, // RWBuffer<uint4> u0
        0x0200_0068, 1,
        0x0400_009b, 1, 1, 1,
    ];
    for (output, (slot, element)) in [
        (2, Some(0)),
        (2, Some(3)),
        (2, Some(4)),
        (3, Some(1)),
        (4, Some(0)),
        (4, Some(2)),
        (4, Some(3)),
        (2, None),
        (3, None),
        (4, None),
    ]
    .into_iter()
    .enumerate()
    {
        if let Some(element) = element {
            instructions.extend([
                0x0a00_002d,
                0x0010_00f2,
                0,
                0x4002,
                element,
                0,
                0,
                0,
                0x0010_7e46,
                slot,
            ]);
        } else {
            instructions.extend([0x0500_0079, 0x0010_00f2, 0, 0x0010_7000, slot]);
        }
        instructions.extend([
            0x0a00_00a4,
            0x0011_e0f2,
            0,
            0x4002,
            output as u32,
            0,
            0,
            0,
            0x0010_0e46,
            0,
        ]);
    }
    instructions.push(0x0100_003e);
    shader(0x0005_0050, &[], &[], &instructions)
}

#[allow(dead_code)]
pub fn compute_buffer_texel_shader(component: u32) -> Vec<u8> {
    #[rustfmt::skip]
    let instructions = [
        0x0400_0858, 0x0010_7000, 4, component, // Buffer<T> t4
        0x0400_089c, 0x0011_e000, 0, 0x4444, // RWBuffer<uint4> u0
        0x0200_0068, 1,
        0x0400_009b, 1, 1, 1,
        0x0a00_002d, 0x0010_00f2, 0, 0x4002, 0, 0, 0, 0, 0x0010_7e46, 4,
        0x0a00_00a4, 0x0011_e0f2, 0, 0x4002, 0, 0, 0, 0, 0x0010_0e46, 0,
        0x0a00_002d, 0x0010_00f2, 0, 0x4002, 1, 0, 0, 0, 0x0010_7e46, 4,
        0x0a00_00a4, 0x0011_e0f2, 0, 0x4002, 1, 0, 0, 0, 0x0010_0e46, 0,
        0x0500_0079, 0x0010_00f2, 0, 0x0010_7000, 4, // bufinfo by actual texel stride
        0x0a00_00a4, 0x0011_e0f2, 0, 0x4002, 2, 0, 0, 0, 0x0010_0e46, 0,
        0x0100_003e,
    ];
    shader(0x0005_0050, &[], &[], &instructions)
}

#[allow(dead_code)]
pub fn pixel_typed_buffer_atomic_shader() -> Vec<u8> {
    #[rustfmt::skip]
    let instructions = [
        0x0400_089c, 0x0011_e000, 1, 0x4444, // RWBuffer<uint> u1
        0x0200_0068, 1,
        0x0c00_00b4, 0x0010_0012, 0, 0x0011_e000, 1, 0x0000_4002, 1, 0, 0, 0, 0x0000_4001, 7,
        0x0100_003e,
    ];
    shader(0x50, &[], &[], &instructions)
}

#[allow(dead_code)]
pub fn pixel_typed_texture_uav_shader(array: bool) -> Vec<u8> {
    let dimension = if array { 8 } else { 3 };
    #[rustfmt::skip]
    let mut instructions = vec![
        0x0400_009c | (dimension << 11), 0x0011_e000, 3, 0x4444, // uint texture UAV u3
        0x0400_009e, 0x0011_e000, 1, 16, // structured output UAV u1
        0x0300_009d, 0x0011_e000, 2, // raw output UAV u2
        0x0200_0068, 1,
    ];
    if array {
        // Add to (1,0,1) in the view, exposing the ordered result through a typed load.
        #[rustfmt::skip]
        instructions.extend([0x0c00_00b4, 0x0010_0012, 0, 0x0011_e000, 3, 0x0000_4002, 1, 0, 1, 0, 0x0000_4001, 7]);
    } else {
        #[rustfmt::skip]
        instructions.extend([0x0d00_00a4, 0x0011_e0f2, 3, 0x0000_4002, 1, 0, 0, 0, 0x0000_4002, 99, 0, 0, 0]);
    }
    #[rustfmt::skip]
    instructions.extend([
        0x0a00_00a3, 0x0010_00f2, 0, 0x0000_4002, 1, 0, u32::from(array), 0, 0x0011_ee46, 3,
        0x0900_00a8, 0x0011_e0f2, 1, 0x0000_4001, 0, 0x0000_4001, 0, 0x0010_0e46, 0,
        0x0700_00a6, 0x0011_e012, 2, 0x0000_4001, 0, 0x0010_000a, 0,
        0x0100_003e,
    ]);
    shader(0x50, &[], &[], &instructions)
}

#[allow(dead_code)]
pub fn compute_typed_uav_shader(component: u32, mask: u32, load: bool) -> Vec<u8> {
    compute_typed_uav_at(component, mask, load, 3, [1, 0, 0])
}

#[allow(dead_code)]
pub fn compute_store_texture_value(component: u32, values: [u32; 4]) -> Vec<u8> {
    compute_store_texture_value_at(component, values, 3, [1, 0, 0])
}

#[allow(dead_code)]
pub fn compute_store_texture_value_at(
    component: u32,
    values: [u32; 4],
    dimension: u32,
    [x, y, z]: [u32; 3],
) -> Vec<u8> {
    #[rustfmt::skip]
    let instructions = [
        0x0400_009c | dimension << 11, 0x0011_e000, 0, component, // typed UAV u0
        0x0400_009b, 1, 1, 1,
        0x0d00_00a4, 0x0011_e0f2, 0, 0x4002, x, y, z, 0,
        0x4002, values[0], values[1], values[2], values[3],
        0x0100_003e,
    ];
    shader(0x0005_0050, &[], &[], &instructions)
}

#[allow(dead_code)]
pub fn compute_store_buffer_value(component: u32, values: [u32; 4]) -> Vec<u8> {
    #[rustfmt::skip]
    let instructions = [
        0x0400_089c, 0x0011_e000, 0, component, // typed buffer u0
        0x0200_005f, 0x0002_0012, // dcl_input vThreadID.x
        0x0400_009b, 4, 1, 1,
        0x0900_00a4, 0x0011_e0f2, 0, 0x0002_000a,
        0x4002, values[0], values[1], values[2], values[3],
        0x0100_003e,
    ];
    shader(0x0005_0050, &[], &[], &instructions)
}

#[allow(dead_code)]
pub fn pixel_store_narrow_texture(value: u32) -> Vec<u8> {
    #[rustfmt::skip]
    let instructions = [
        0x0400_189c, 0x0011_e000, 1, 0x4444, // RWTexture2D<uint> u1
        0x0d00_00a4, 0x0011_e0f2, 1, 0x4002, 1, 0, 0, 0, 0x4002, value, 0, 0, 0,
        0x0100_003e,
    ];
    shader(0x50, &[], &[], &instructions)
}

#[allow(dead_code)]
pub fn compute_store_narrow_window() -> Vec<u8> {
    let mut code = Vec::new();
    for slot in 0..8 {
        code.extend([0x0400_189c, 0x0011_e000, slot, 0x5555]);
    }
    code.extend([0x0400_009b, 1, 1, 1]);
    for slot in 0..8 {
        let red = ((slot + 1) as f32 / 8.).to_bits();
        #[rustfmt::skip]
        code.extend([0x0d00_00a4, 0x0011_e0f2, slot, 0x4002, 1, 0, 0, 0,
                     0x4002, red, 0, 0, 0]);
    }
    code.push(0x0100_003e);
    shader(0x0005_0050, &[], &[], &code)
}

#[allow(dead_code)]
pub fn compute_typed_uav_at(
    component: u32,
    mask: u32,
    load: bool,
    dimension: u32,
    coord: [u32; 3],
) -> Vec<u8> {
    let mut instructions = vec![
        0x0400_009c | (dimension << 11),
        0x0011_e000,
        3,
        component, // dcl_uav_typed_texture2d u3
        0x0400_009e,
        0x0011_e000,
        0,
        16, // RWStructuredBuffer<uint4> u0
        0x0200_0068,
        1,
        0x0400_009b,
        1,
        1,
        1,
        0x0d00_00a4,
        0x0011_e002 | (mask << 4),
        3,
        0x0000_4002,
        coord[0],
        coord[1],
        coord[2],
        0,
        0x0000_4002,
        0x3f40_0000,
        0,
        0,
        0, // first channel 0.75f or raw bits
    ];
    if load {
        instructions.extend([
            0x0a00_00a3,
            0x0010_00f2,
            0,
            0x0000_4002,
            coord[0],
            coord[1],
            coord[2],
            0, // load matching origin
            0x0011_ee46,
            3,
            0x0900_00a8,
            0x0011_e0f2,
            0,
            0x0000_4001,
            0,
            0x0000_4001,
            0,
            0x0010_0e46,
            0,
        ]);
    }
    if load {
        instructions.extend([
            0x0a00_00a3,
            0x0010_00f2,
            0,
            0x0000_4002,
            u32::MAX,
            0,
            0,
            0,
            0x0011_ee46,
            3,
            0x0900_00a8,
            0x0011_e0f2,
            0,
            0x0000_4001,
            1,
            0x0000_4001,
            0,
            0x0010_0e46,
            0,
        ]);
    }
    instructions.push(0x0100_003e);
    shader(0x0005_0050, &[], &[], &instructions)
}

#[allow(dead_code)]
pub fn compute_uint_texture_load_at(dimension: u32, coord: [u32; 3]) -> Vec<u8> {
    compute_integer_texture_load_at(dimension, coord, 0x4444)
}

#[allow(dead_code)]
pub fn compute_integer_texture_load_at(dimension: u32, coord: [u32; 3], component: u32) -> Vec<u8> {
    shader(
        0x0005_0050,
        &[],
        &[],
        &[
            0x0400_009e,
            0x0011_e000,
            0,
            16,
            0x0400_0058 | (dimension << 11),
            0x0010_7000,
            4,
            component,
            0x0200_0068,
            1,
            0x0400_009b,
            1,
            1,
            1,
            0x0a00_002d,
            0x0010_00f2,
            0,
            0x0000_4002,
            coord[0],
            coord[1],
            coord[2],
            0,
            0x0010_7e46,
            4,
            0x0900_00a8,
            0x0011_e0f2,
            0,
            0x0000_4001,
            0,
            0x0000_4001,
            0,
            0x0010_0e46,
            0,
            0x0100_003e,
        ],
    )
}

#[allow(dead_code)]
pub fn compute_typed_texture_atomics(component: u32) -> Vec<u8> {
    compute_typed_texture_atomics_at(component, 8, [1, 0, 1])
}

#[allow(dead_code)]
pub fn dependent_typed_atomics_pixel_shader(last_row: u32, float_exchange: bool) -> Vec<u8> {
    #[rustfmt::skip]
    let code = [
        0x0400_409c, 0x0011_e000, 1, 0x4444, // RWTexture2DArray<uint> u1
        0x0400_409c, 0x0011_e000, 2, 0x4444,
        0x0400_409c, 0x0011_e000, 3, if float_exchange { 0x5555 } else { 0x4444 },
        0x0300_0065, 0x0010_2012, 0, // dcl_output o0.x
        0x0200_0068, 2,
        // r1.x = atomicAdd(A[0, 0, 1], 1)
        0x0c00_00b4, 0x0010_0012, 1, 0x0011_e000, 1,
        0x4002, 0, 0, 1, 0, 0x4001, 1,
        // r1.y = atomicAdd(B[r1.x & 1, last_row, 1], 5)
        0x0800_0036, 0x0010_00f2, 0, 0x4002, 0, last_row, 1, 0,
        0x0700_0001, 0x0010_0012, 0, 0x0010_000a, 1, 0x4001, 1,
        0x0900_00b4, 0x0010_0022, 1, 0x0011_e000, 2,
        0x0010_0e46, 0, 0x4001, 5,
        // r1.z is the previous value after adding to C or exchanging a float's bits.
        0x0500_0036, 0x0010_0012, 0, 0x0010_001a, 1,
        if float_exchange { 0x0900_00b8 } else { 0x0900_00b4 }, 0x0010_0042, 1, 0x0011_e000, 3,
        0x0010_0e46, 0, 0x4001, if float_exchange { 0x7fc1_2345 } else { 7 },
        0x0500_0036, 0x0010_2012, 0, 0x0010_002a, 1,
        0x0100_003e,
    ];
    integer_target_signature(shader(0x50, &[], &[("SV_Target", 64, 0)], &code), false)
}

#[allow(dead_code)]
pub fn typed_uav_pressure_pixel_shader(last_row: u32) -> Vec<u8> {
    let mut code = Vec::new();
    for slot in 1..=3 {
        code.extend([0x0400_409c, 0x0011_e000, slot, 0x4444]); // RWTexture2DArray<uint>
    }
    for slot in 4..=7 {
        code.extend([0x0400_189c, 0x0011_e000, slot, 0x4444]); // RWTexture2D<uint>
    }
    code.extend([0x0300_0065, 0x0010_2012, 0, 0x0200_0068, 1]);
    for slot in 1..=3 {
        #[rustfmt::skip]
        code.extend([
            0x0c00_00b4, 0x0010_0012, 0, 0x0011_e000, slot,
            0x4002, 0, last_row, 1, 0, 0x4001, slot,
        ]);
    }
    code.extend([0x0500_0036, 0x0010_2012, 0, 0x0010_000a, 0]); // o0.x = previous atomic value
    for slot in 4..=7 {
        #[rustfmt::skip]
        code.extend([
            0x0a00_00a3, 0x0010_00f2, 0, 0x4002, 0, 0, 0, 0, 0x0011_ee46, slot,
            0x0700_001e, 0x0010_0012, 0, 0x0010_000a, 0, 0x4001, slot,
            0x0a00_00a4, 0x0011_e0f2, slot, 0x4002, 0, 0, 0, 0, 0x0010_0e46, 0,
        ]);
    }
    code.push(0x0100_003e);
    integer_target_signature(shader(0x50, &[], &[("SV_Target", 64, 0)], &code), false)
}

#[allow(dead_code)]
pub fn observe_dependent_typed_atomics(last_row: u32, float_exchange: bool) -> Vec<u8> {
    let mut code = vec![0x0400_009e, 0x0011_e000, 0, 4]; // RWStructuredBuffer<uint> u0
    for slot in 0..3 {
        code.extend([
            0x0400_4058,
            0x0010_7000,
            slot,
            if slot == 2 && float_exchange {
                0x5555
            } else {
                0x4444
            },
        ]);
    }
    #[rustfmt::skip]
    code.extend([
        0x0400_1858, 0x0010_7000, 3, 0x4444, // Texture2D<uint> t3
        0x0200_0068, 1,
        0x0400_009b, 1, 1, 1,
    ]);
    for (index, (slot, [x, y, z])) in [
        (0, [0, 0, 1]), // A final
        (1, [0, last_row, 1]),
        (1, [1, last_row, 1]), // B final
        (2, [0, last_row, 1]),
        (2, [5, last_row, 1]), // C final
        (0, [0, 0, 0]),
        (2, [0, last_row, 0]), // untouched layers
        (3, [0, 0, 0]),
        (3, [1, 0, 0]),
        (3, [0, 1, 0]),
        (3, [1, 1, 0]), // RTV
    ]
    .into_iter()
    .enumerate()
    {
        #[rustfmt::skip]
        code.extend([
            0x0a00_002d, 0x0010_0012, 0, 0x4002, x, y, z, 0, 0x0010_7e46, slot,
            0x0900_00a8, 0x0011_e012, 0, 0x4001, index as u32, 0x4001, 0, 0x0010_000a, 0,
        ]);
    }
    code.push(0x0100_003e);
    shader(0x0005_0050, &[], &[], &code)
}

#[allow(dead_code)]
pub fn typed_uav_dimensions_with_atomic() -> Vec<u8> {
    let mut code = Vec::new();
    for slot in 0..8 {
        code.extend([0x0400_189c, 0x0011_e000, slot, 0x4444]); // RWTexture2D<uint>
    }
    #[rustfmt::skip]
    code.extend([
        0x0200_0068, 2, // dcl_temps 2
        0x0400_009b, 1, 1, 1, // dcl_thread_group
        0x0500_0036, 0x0010_0012, 0, 0x4001, 0, // mov r0.x, l(0)
    ]);
    for slot in 0..8 {
        #[rustfmt::skip]
        code.extend([
            0x0700_103d, 0x0010_0032, 1, 0x4001, 0, 0x0011_ee46, slot, // resinfo_uint r1.xy, l(0), u[slot]
            0x0700_001e, 0x0010_0012, 0, 0x0010_000a, 0, 0x0010_000a, 1, // add width
            0x0700_001e, 0x0010_0012, 0, 0x0010_000a, 0, 0x0010_001a, 1, // add height
        ]);
    }
    #[rustfmt::skip]
    code.extend([
        0x0c00_00b4, 0x0010_0012, 1, 0x0011_e000, 7, 0x4002, 0, 0, 0, 0, 0x0010_000a, 0, // imm_atomic_iadd
        0x0100_003e,
    ]);
    shader(0x0005_0050, &[], &[], &code)
}

#[allow(dead_code)]
pub fn float_uav_exchange_shader(dimension: u32, exchange: bool, bits: u32) -> Vec<u8> {
    #[rustfmt::skip]
    let instructions = [
        0x0400_009c | dimension << 11, 0x0011_e000, 3, 0x5555,
        0x0400_009e, 0x0011_e000, 0, 16,
        0x0200_0068, 2,
        0x0400_009b, 1, 1, 1,
        // Preserve the old value without any float arithmetic.
        if exchange {0x0c00_00b8} else {0x0c00_00b4},
        0x0010_0012, 0, 0x0011_e000, 3, 0x4002, 1, 1, 0, 0, 0x4001, bits,
        0x0900_00a8, 0x0011_e012, 0, 0x4001, 0, 0x4001, 0, 0x0010_000a, 0,
        // The normal typed load must observe the exchange and the format's alpha default.
        0x0a00_00a3, 0x0010_00f2, 1, 0x4002, 1, 1, 0, 0, 0x0011_ee46, 3,
        0x0900_00a8, 0x0011_e0f2, 0, 0x4001, 1, 0x4001, 0, 0x0010_0e46, 1,
        0x0100_003e,
    ];
    shader(0x0005_0050, &[], &[], &instructions)
}

#[allow(dead_code)]
pub fn compute_typed_texture_atomics_at(
    component: u32,
    dimension: u32,
    [x, y, z]: [u32; 3],
) -> Vec<u8> {
    #[rustfmt::skip]
    let mut instructions = vec![
        0x0400_009c | dimension << 11, 0x0011_e000, 3, component, // typed texture u3
        0x0400_009e, 0x0011_e000, 0, 16, // RWStructuredBuffer u0
        0x0200_0068, 4, // dcl_temps
        0x0400_009b, 1, 1, 1,
        // Consecutive operations on the requested texel return its previous values.
        0x0c00_00b4, 0x0010_0012, 0, 0x0011_e000, 3, 0x0000_4002, x, y, z, 0, 0x0000_4001, 3,
        0x0c00_00ba, 0x0010_0022, 0, 0x0011_e000, 3, 0x0000_4002, x, y, z, 0, 0x0000_4001, 0xffff_fffd,
        0x0c00_00bd, 0x0010_0042, 0, 0x0011_e000, 3, 0x0000_4002, x, y, z, 0, 0x0000_4001, 17,
        0x0e00_00b9, 0x0010_0082, 0, 0x0011_e000, 3, 0x0000_4002, x, y, z, 0, 0x0000_4001, 17, 0x0000_4001, 23,
        0x0900_00a8, 0x0011_e0f2, 0, 0x0000_4001, 0, 0x0000_4001, 0, 0x0010_0e46, 0,
        // Ordinary typed load must observe the atomic update.
        0x0a00_00a3, 0x0010_00f2, 1, 0x0000_4002, x, y, z, 0, 0x0011_ee46, 3,
        0x0900_00a8, 0x0011_e0f2, 0, 0x0000_4001, 1, 0x0000_4001, 0, 0x0010_0e46, 1,
    ];
    // Exercise the remaining atomic families on a second texel. The initial exchange
    // makes their old-value sequences independent of the previous dispatch.
    for (opcode, dest, register, operand) in [
        (0xb8, 0x0010_0012, 2, 0x8000_0033), // exchange
        (0xb5, 0x0010_0012, 2, 0x8000_0011), // and
        (0xb6, 0x0010_0022, 2, 0x0000_0066), // or
        (0xb7, 0x0010_0042, 2, 0x0000_0005), // xor
        (0xbd, 0x0010_0082, 2, 0x2100_0000), // umin
        (0xbc, 0x0010_0012, 3, 0x9000_0003), // umax
        (0xba, 0x0010_0022, 3, 0xffff_fff1), // imax
        (0xbb, 0x0010_0042, 3, 0xffff_ffe0), // imin
    ] {
        instructions.extend([
            0x0c00_0000 | opcode,
            dest,
            register,
            0x0011_e000,
            3,
            0x4002,
            0,
            0,
            1,
            0,
            0x4001,
            operand,
        ]);
    }
    #[rustfmt::skip]
    instructions.extend([
        0x0a00_00a3, 0x0010_0082, 3, 0x4002, 0, 0, 1, 0, 0x0011_e006, 3,
        0x0900_00a8, 0x0011_e0f2, 0, 0x4001, 2, 0x4001, 0, 0x0010_0e46, 2,
        0x0900_00a8, 0x0011_e0f2, 0, 0x4001, 3, 0x4001, 0, 0x0010_0e46, 3,
        0x0100_003e,
    ]);
    shader(0x0005_0050, &[], &[], &instructions)
}

#[allow(dead_code)]
pub fn compute_paged_texture_atomics() -> Vec<u8> {
    #[rustfmt::skip]
    let mut instructions = vec![
        0x0400_189c, 0x0011_e000, 3, 0x4444, // RWTexture2D<uint> u3
        0x0400_009e, 0x0011_e000, 0, 16, // RWStructuredBuffer<uint4> u0
        0x0200_0068, 2,
        0x0400_009b, 1, 1, 1,
        0x0500_0036, 0x0010_00f2, 0, 0x4001, 0,
    ];
    for (row, y, increment) in [(0, 4095, 3), (1, 4096, 7)] {
        #[rustfmt::skip]
        instructions.extend([
            0x0c00_00b4, 0x0010_0012, 0, 0x0011_e000, 3, 0x4002, 8191, y, 0, 0, 0x4001, increment,
            0x0a00_00a3, 0x0010_00f2, 1, 0x4002, 8191, y, 0, 0, 0x0011_ee46, 3,
            0x0500_0036, 0x0010_0022, 0, 0x0010_000a, 1,
            0x0900_00a8, 0x0011_e0f2, 0, 0x4001, row, 0x4001, 0, 0x0010_0e46, 0,
        ]);
    }
    instructions.push(0x0100_003e);
    shader(0x0005_0050, &[], &[], &instructions)
}

#[allow(dead_code)]
pub fn compute_ordered_texture_atomics(threads: u32, row: u32) -> Vec<u8> {
    let mut instructions = vec![0x0400_009e, 0x0011_e000, 0, 16]; // RWStructuredBuffer<uint4> u0
    for slot in 1..7 {
        instructions.extend([0x0300_009d, 0x0011_e000, slot]); // RWByteAddressBuffer
    }
    #[rustfmt::skip]
    instructions.extend([
        0x0400_189c, 0x0011_e000, 7, 0x4444, // RWTexture2D<uint> u7
        0x0400_009f, 0x0011_f000, 0, 16, // TGSM for the workgroup exchange
        0x0200_005f, 0x0002_0012, // vThreadID.x
        0x0200_005f, 0x0002_4000, // vThreadIDInGroupFlattened
        0x0200_0068, 3, // r0 results, r1 dependent address, r2 raw address
        0x0400_009b, threads, 1, 1,
        0x0800_0036, 0x0010_00f2, 0, 0x4002, 0, 0, 0, 0,
        0x0c00_00b4, 0x0010_0012, 0, 0x0011_e000, 7, 0x4002, 8191, row, 0, 0, 0x4001, 3,
        0x0800_0036, 0x0010_00f2, 1, 0x4002, 0, row, 0, 0,
        0x0500_0036, 0x0010_0012, 1, 0x0010_000a, 0,
        0x0900_00b8, 0x0010_0022, 0, 0x0011_e000, 7, 0x0010_0e46, 1, 0x4001, 17,
        0x0700_00a3, 0x0010_0042, 0, 0x0010_0e46, 1, 0x0011_e006, 7,
        0x0600_0029, 0x0010_0012, 2, 0x0002_400a, 0x4001, 2, // local slot
        0x0700_00a6, 0x0011_f012, 0, 0x0010_000a, 2, 0x0010_000a, 0,
        0x0100_18be, // sync_g_t
        0x0700_0057, 0x0010_0022, 2, 0x0010_000a, 2, 0x4001, if threads > 1 {4} else {0},
        0x0700_00a5, 0x0010_0082, 0, 0x0010_001a, 2, 0x0011_f006, 0, // sibling old value
        0x0800_00a8, 0x0011_e0f2, 0, 0x0002_000a, 0x4001, 0, 0x0010_0e46, 0,
        0x0600_0029, 0x0010_0012, 2, 0x0002_000a, 0x4001, 2, // disjoint raw writes
    ]);
    for slot in 1..7 {
        instructions.extend([0x0700_00a6, 0x0011_e012, slot, 0x0010_000a, 2, 0x4001, slot]);
    }
    instructions.push(0x0100_003e);
    shader(0x0005_0050, &[], &[], &instructions)
}

#[allow(dead_code)]
pub fn compute_mixed_texture_atomics() -> Vec<u8> {
    let mut instructions = Vec::new();
    for slot in 0..3 {
        instructions.extend([0x0300_009d, 0x0011_e000, slot]); // RWByteAddressBuffer
    }
    for slot in 3..8 {
        instructions.extend([0x0400_189c, 0x0011_e000, slot, 0x4444]); // RWTexture2D<uint>
    }
    instructions.extend([0x0200_0068, 1, 0x0400_009b, 1, 1, 1]);
    for slot in 3..8 {
        #[rustfmt::skip]
        instructions.extend([
            0x0c00_00b4, 0x0010_0012, 0, 0x0011_e000, slot, 0x4002, 0, 0, 0, 0, 0x4001, slot,
        ]);
    }
    for slot in 0..3 {
        instructions.extend([0x0700_00a6, 0x0011_e012, slot, 0x4001, 0, 0x0010_000a, 0]);
    }
    instructions.push(0x0100_003e);
    shader(0x0005_0050, &[], &[], &instructions)
}

#[allow(dead_code)]
pub fn pixel_buffer_arena_shader() -> Vec<u8> {
    #[rustfmt::skip]
    let code = [
        0x0300_0065, 0x0010_20f2, 0,
        0x0300_00a1, 0x0010_7000, 7, // ByteAddressBuffer t7
        0x0300_009d, 0x0011_e000, 1, // RWByteAddressBuffer u1
        0x0400_009e, 0x0011_e000, 2, 4, // AppendStructuredBuffer<uint> u2
        0x0400_089c, 0x0011_e000, 3, 0x4444, // RWBuffer<uint4> u3
        0x0300_009d, 0x0011_e000, 4,
        0x0300_009d, 0x0011_e000, 5,
        0x0200_0068, 2,
        0x0800_0036, 0x0010_00f2, 0, 0x4002, 0, 17, 19, 23,
        0x0700_00a5, 0x0010_0012, 0, 0x4001, 0, 0x0010_7006, 7,
        0x0500_0079, 0x0010_0022, 0, 0x0010_7000, 7,
        0x0500_0079, 0x0010_0042, 0, 0x0011_e000, 3,
        0x0900_00b4, 0x0010_0012, 1, 0x0011_e000, 1, 0x4001, 0, 0x0010_000a, 0,
        0x0500_00b2, 0x0010_0022, 1, 0x0011_e000, 2,
        0x0900_00a8, 0x0011_e012, 2, 0x0010_001a, 1, 0x4001, 0, 0x0010_000a, 0,
        0x0a00_00a4, 0x0011_e0f2, 3, 0x4002, 1, 0, 0, 0, 0x0010_0e46, 0,
        0x0700_00a6, 0x0011_e012, 4, 0x4001, 4, 0x0010_000a, 0,
        0x0700_00a6, 0x0011_e012, 5, 0x4001, 8, 0x0010_000a, 0,
        0x0800_0036, 0x0010_20f2, 0, 0x0000_4002, 0, 0x3f80_0000, 0, 0x3f80_0000,
        0x0100_003e,
    ];
    shader(0x50, &[], &[("SV_Target", 64, 0)], &code)
}

#[allow(dead_code)]
pub fn pixel_raw_uav_read_shader() -> Vec<u8> {
    #[rustfmt::skip]
    let instructions = [
        0x0300_009d, 0x0011_e000, 1,
        0x0300_0065, 0x0010_20f2, 0,
        0x0700_00a5, 0x0010_20f2, 0, 0x4001, 0, 0x0011_ee46, 1,
        0x0100_003e,
    ];
    shader(0x50, &[], &[("SV_Target", 64, 0)], &instructions)
}

#[allow(dead_code)]
pub fn pixel_raw_uav_shader() -> Vec<u8> {
    #[rustfmt::skip]
    let instructions = [
        0x0300_009d, 0x0011_e000, 1, // dcl_uav_raw u1
        0x0300_0065, 0x0010_20f2, 0, // dcl_output o0
        0x0200_0068, 2,
        // store_raw u1.x, 0, 0x11223344
        0x0700_00a6, 0x0011_e012, 1, 0x0000_4001, 0, 0x0000_4001, 0x1122_3344,
        // imm_atomic_iadd r0.x, u1, l(4,0,0,0), l(7)
        0x0c00_00b4, 0x0010_0012, 0, 0x0011_e000, 1, 0x0000_4002, 4, 0, 0, 0, 0x0000_4001, 7,
        // store_raw u1.x, 8, r0.x
        0x0700_00a6, 0x0011_e012, 1, 0x0000_4001, 8, 0x0010_000a, 0,
        // store_raw u1.x, 16, 0xffffffff (just outside the view)
        0x0700_00a6, 0x0011_e012, 1, 0x0000_4001, 16, 0x0000_4001, 0xffff_ffff,
        // Read the new UAV value and output green iff it is nonzero.
        0x0700_00a5, 0x0010_0012, 1, 0x0000_4001, 4, 0x0011_ee46, 1,
        0x0f00_0037, 0x0010_20f2, 0, 0x0010_000a, 1,
        0x0000_4002, 0, 0x3f80_0000, 0, 0x3f80_0000,
        0x0000_4002, 0, 0, 0, 0x3f80_0000,
        0x0100_003e,
    ];
    shader(0x50, &[], &[("SV_Target", 64, 0)], &instructions)
}

#[allow(dead_code)]
pub fn fenced_pixel_uav_shader(fence: u32, height: u32) -> Vec<u8> {
    #[rustfmt::skip]
    let instructions = [
        0x0301_009d, 0x0011_e000, 1, // globally coherent raw UAV u1
        0x0401_189c, 0x0011_e000, 2, 0x4444, // globally coherent Texture2D<uint> UAV u2
        0x0400_2064, 0x0010_1032, 0, 1, // SV_Position.xy
        0x0300_0065, 0x0010_20f2, 0,
        0x0200_0068, 3,
        0x0500_001c, 0x0010_0032, 0, 0x0010_1e46, 0, // ftou r0.xy, v0.xy
        0x0700_0029, 0x0010_0042, 0, 0x0010_001a, 0, 0x4001, 2, // y * width
        0x0700_001e, 0x0010_0042, 0, 0x0010_002a, 0, 0x0010_000a, 0, // y * width + x
        0x0700_001e, 0x0010_0012, 1, 0x0010_002a, 0, 0x4001, 17,
        0x0700_00a4, 0x0011_e0f2, 2, 0x0010_0046, 0, 0x0010_0006, 1, // u2[x,y] = index + 17
        0x0304_001f, 0x0010_000a, 0,
        0x0100_00be | fence, // Both paths publish before incrementing.
        0x0100_0012,
        0x0100_00be | fence,
        0x0100_0015,
        0x0900_00b4, 0x0010_0022, 1, 0x0011_e000, 1, 0x4001, 0, 0x4001, 1,
        0x0700_0020, 0x0010_0042, 1, 0x0010_001a, 1, 0x4001, 4 * height - 1,
        0x0304_001f, 0x0010_002a, 1,
        0x0a00_00a3, 0x0010_0012, 2, 0x4002, 0, 0, 0, 0, 0x0011_e006, 2,
        0x0a00_00a3, 0x0010_0022, 2, 0x4002, 3, height - 1, 0, 0, 0x0011_e006, 2,
        0x0700_001e, 0x0010_0042, 2, 0x0010_000a, 2, 0x0010_001a, 2,
        0x0700_00a6, 0x0011_e012, 1, 0x4001, 4, 0x0010_002a, 2,
        0x0100_0015,
        0x0800_0036, 0x0010_20f2, 0, 0x4002, 0, 1f32.to_bits(), 0, 1f32.to_bits(),
        0x0100_003e,
    ];
    shader(
        0x50,
        &[("SV_Position", 1, 0)],
        &[("SV_Target", 64, 0)],
        &instructions,
    )
}

#[allow(dead_code)]
pub fn rasterizer_ordered_uav_shader() -> Vec<u8> {
    rasterizer_ordered_uav_add(1)
}

#[allow(dead_code)]
pub fn rasterizer_ordered_uav_add(increment: u32) -> Vec<u8> {
    #[rustfmt::skip]
    let instructions = [
        0x0302_009d, 0x0011_e000, 1, // raw ROV u1
        0x0402_189c, 0x0011_e000, 2, 0x4444, // Texture2D<uint> ROV u2
        0x0200_0068, 1,
        0x0700_00a5, 0x0010_0012, 0, 0x4001, 0, 0x0011_e006, 1,
        0x0a00_00a3, 0x0010_0022, 0, 0x4002, 0, 0, 0, 0, 0x0011_e006, 2,
        0x0700_0029, 0x0010_0032, 0, 0x0010_0e46, 0, 0x4001, 1,
        0x0700_001e, 0x0010_0032, 0, 0x0010_0e46, 0, 0x4001, increment,
        0x0700_00a6, 0x0011_e012, 1, 0x4001, 0, 0x0010_000a, 0,
        0x0a00_00a4, 0x0011_e0f2, 2, 0x4002, 0, 0, 0, 0, 0x0010_0556, 0,
        0x0100_003e,
    ];
    shader(0x50, &[], &[], &instructions)
}

#[allow(dead_code)]
pub fn layered_rasterizer_ordered_uav_shader() -> Vec<u8> {
    #[rustfmt::skip]
    let code = [
        0x0302_009d, 0x0011_e000, 1,
        0x0400_0864, 0x0010_1012, 2, 4, // SV_RenderTargetArrayIndex
        0x0300_0065, 0x0010_20f2, 0,
        0x0200_0068, 1,
        0x0700_00a5, 0x0010_0012, 0, 0x4001, 0, 0x0011_e006, 1,
        0x0700_0029, 0x0010_0012, 0, 0x0010_000a, 0, 0x4001, 1,
        0x0700_001e, 0x0010_0012, 0, 0x0010_000a, 0, 0x0010_100a, 2,
        0x0700_00a6, 0x0011_e012, 1, 0x4001, 0, 0x0010_000a, 0,
        0x0800_0036, 0x0010_20f2, 0, 0x4002, 0, 0x3f80_0000, 0, 0x3f80_0000,
        0x0100_003e,
    ];
    shader(
        0x50,
        &[("SV_RenderTargetArrayIndex", 4, 2)],
        &[("SV_Target", 64, 0)],
        &code,
    )
}

#[allow(dead_code)]
pub fn early_depth_pixel_uav_shader() -> Vec<u8> {
    #[rustfmt::skip]
    let instructions = [
        0x0100_206a, // dcl_globalFlags forceEarlyDepthStencil
        0x0300_009d, 0x0011_e000, 1, // dcl_uav_raw u1
        0x0200_0065, 0x0000_c001, // dcl_output oDepth
        0x0200_0068, 1,
        // imm_atomic_iadd r0.x, u1, l(4,0,0,0), l(7)
        0x0c00_00b4, 0x0010_0012, 0, 0x0011_e000, 1, 0x0000_4002, 4, 0, 0, 0, 0x0000_4001, 7,
        // mov oDepth, l(0.25)
        0x0400_0036, 0x0000_c001, 0x0000_4001, 0x3e80_0000,
        // discard_nz l(1)
        0x0304_000d, 0x0000_4001, 1,
        0x0100_003e,
    ];
    shader(0x50, &[], &[("SV_Depth", 65, u32::MAX)], &instructions)
}

#[allow(dead_code)]
pub fn pixel_raw_uav_only_shader() -> Vec<u8> {
    #[rustfmt::skip]
    let instructions = [
        0x0300_009d, 0x0011_e000, 0, // dcl_uav_raw u0
        0x0200_0068, 1,
        // imm_atomic_iadd r0.x, u0, l(4,0,0,0), l(7)
        0x0c00_00b4, 0x0010_0012, 0, 0x0011_e000, 0, 0x0000_4002, 4, 0, 0, 0, 0x0000_4001, 7,
        0x0100_003e,
    ];
    shader(0x50, &[], &[], &instructions)
}

#[allow(dead_code)]
pub fn position_only_vertex_shader() -> Vec<u8> {
    let instructions = [
        0x0300_005f,
        0x0010_10f2,
        0,
        0x0400_0067,
        0x0010_20f2,
        0,
        1,
        0x0500_0036,
        0x0010_20f2,
        0,
        0x0010_1e46,
        0,
        0x0100_003e,
    ];
    shader(
        0x0001_0050,
        &[("POSITION", 0, 0)],
        &[("SV_Position", 1, 0)],
        &instructions,
    )
}

#[allow(dead_code)]
pub fn wide_sampled_atlas_shader() -> Vec<u8> {
    wide_sampled_atlas_program(false)
}

#[allow(dead_code)]
pub fn wide_sampled_atlas_atomic_shader() -> Vec<u8> {
    wide_sampled_atlas_program(true)
}

fn wide_sampled_atlas_program(atomic: bool) -> Vec<u8> {
    let mut code = vec![0x0300_005a, 0x0010_6000, 0]; // dcl_sampler s0
    if atomic {
        code.extend([0x0400_189c, 0x0011_e000, 1, 0x4444]); // RWTexture2D<uint> u1
    }
    for slot in 0..128 {
        let (dimension, component) = match slot % 4 {
            1 => (8, 0x4444), // Texture2DArray<uint>
            2 => (5, 0x3333), // Texture3D<int>
            _ => (3, 0x5555), // Texture2D<float>
        };
        code.extend([0x0400_0058 | dimension << 11, 0x0010_7000, slot, component]);
    }
    code.extend([
        0x0300_0065,
        0x0010_20f2,
        0,
        0x0200_0068,
        2,
        0x0800_0036,
        0x0010_00f2,
        0,
        0x4002,
        0,
        0,
        0,
        0x3f80_0000,
    ]);
    for slot in 0..128 {
        if slot % 4 == 0 {
            code.extend([
                0x0e00_0048,
                0x0010_0012,
                1,
                0x4002,
                0x3f00_0000,
                0x3f00_0000,
                0,
                0,
                0x0010_7e46,
                slot,
                0x0010_6000,
                0,
                0x4001,
                0,
            ]);
        } else {
            let (y, layer, mip) = match slot {
                3 => (2, 0, 0),
                slot if slot % 4 == 1 => (0, 1, 0),
                slot if slot % 4 == 2 => (0, 8, 0),
                _ => (0, 0, 1),
            };
            code.extend([
                0x0a00_002d,
                0x0010_0012,
                1,
                0x4002,
                0,
                y,
                layer,
                mip,
                0x0010_7e46,
                slot,
            ]);
            let convert = match slot % 4 {
                1 => Some(0x56), // utof
                2 => Some(0x2b), // itof
                _ => None,
            };
            if let Some(convert) = convert {
                code.extend([0x0500_0000 | convert, 0x0010_0012, 1, 0x0010_000a, 1]);
            }
        }
        code.extend([
            0x0900_0032,
            0x0010_0012,
            0,
            0x0010_000a,
            1,
            0x4001,
            ((slot + 1) as f32).to_bits(),
            0x0010_000a,
            0,
        ]);
    }
    if atomic {
        // The returned prior value is unused. Add once at texel (0, 0).
        code.extend([0x0a00_00ad, 0x0011_e000, 1, 0x4002, 0, 0, 0, 0, 0x4001, 3]);
    }
    code.extend([0x0500_0036, 0x0010_20f2, 0, 0x0010_0e46, 0, 0x0100_003e]);
    shader(0x50, &[], &[("SV_Target", 64, 0)], &code)
}

#[allow(dead_code)]
pub fn compressed_atlas_pixel_shader() -> Vec<u8> {
    let mut code = Vec::new();
    for slot in 0..64 {
        code.extend([0x0400_1858, 0x0010_7000, slot, 0x5555]);
    }
    #[rustfmt::skip]
    code.extend([
        0x0300_0065, 0x0010_20f2, 0,
        0x0200_0068, 2,
        0x0800_0036, 0x0010_00f2, 0, 0x4002, 0, 0, 0, 0x3f80_0000,
    ]);
    for slot in 0..64 {
        #[rustfmt::skip]
        code.extend([
            0x0a00_002d, 0x0010_0012, 1, 0x4002, 0, 0, 0, 0, 0x0010_7e46, slot,
            0x0900_0032, 0x0010_0012, 0, 0x0010_000a, 1, 0x4001,
            ((slot + 1) as f32).to_bits(), 0x0010_000a, 0,
        ]);
    }
    code.extend([0x0500_0036, 0x0010_20f2, 0, 0x0010_0e46, 0, 0x0100_003e]);
    shader(0x50, &[], &[("SV_Target", 64, 0)], &code)
}

#[allow(dead_code)]
pub fn layered_fenced_pixel_uav_shader() -> Vec<u8> {
    #[rustfmt::skip]
    let instructions = [
        0x0301_009d, 0x0011_e000, 1, // globally coherent raw UAV u1
        0x0401_189c, 0x0011_e000, 2, 0x4444, // globally coherent Texture2D<uint> UAV u2
        0x0400_0864, 0x0010_1012, 2, 4, // interpolant SV_RenderTargetArrayIndex
        0x0300_0065, 0x0010_20f2, 0,
        0x0200_0068, 3,
        0x0500_0036, 0x0010_0012, 0, 0x0010_100a, 2, // r0.x = layer
        0x0500_0036, 0x0010_0022, 0, 0x4001, 0,
        0x0700_001e, 0x0010_0012, 1, 0x0010_000a, 0, 0x4001, 17,
        0x0700_00a4, 0x0011_e0f2, 2, 0x0010_0046, 0, 0x0010_0006, 1, // u2[layer, 0] = layer + 17
        0x0100_40be, // sync_uglobal
        0x0900_00b4, 0x0010_0022, 1, 0x0011_e000, 1, 0x4001, 0, 0x4001, 1,
        0x0100_40be,
        0x0304_001f, 0x0010_001a, 1, // Last arrival reads both published values.
        0x0a00_00a3, 0x0010_0012, 2, 0x4002, 0, 0, 0, 0, 0x0011_e006, 2,
        0x0a00_00a3, 0x0010_0022, 2, 0x4002, 1, 0, 0, 0, 0x0011_e006, 2,
        0x0700_001e, 0x0010_0042, 2, 0x0010_000a, 2, 0x0010_001a, 2,
        0x0700_00a6, 0x0011_e012, 1, 0x4001, 4, 0x0010_002a, 2,
        0x0100_0015,
        0x0800_0036, 0x0010_20f2, 0, 0x4002, 0, 1f32.to_bits(), 0, 1f32.to_bits(),
        0x0100_003e,
    ];
    shader(
        0x50,
        &[("SV_RenderTargetArrayIndex", 4, 2)],
        &[("SV_Target", 64, 0)],
        &instructions,
    )
}

#[allow(dead_code)]
pub fn eight_pixel_raw_atomic_views(distinct_increments: bool, paged: bool) -> Vec<u8> {
    let mut instructions = Vec::new();
    for slot in 0..8 {
        instructions.extend([0x0300_009d, 0x0011_e000, slot]); // dcl_uav_raw u[slot]
    }
    if paged {
        for slot in [0, 127] {
            instructions.extend([0x0300_00a1, 0x0010_7000, slot]); // ByteAddressBuffer
        }
        instructions.extend([0x0200_0068, 2]);
        // Both pages must supply real data. Add their words before all eight atomics.
        for (mask, slot) in [(0x0010_0012, 0), (0x0010_0022, 127)] {
            instructions.extend([0x0700_00a5, mask, 1, 0x4001, 0, 0x0010_7006, slot]);
        }
        instructions.extend([0x0700_001e, 0x0010_0012, 1, 0x0010_000a, 1, 0x0010_001a, 1]);
    } else {
        instructions.extend([0x0200_0068, 1]);
    }
    for slot in 0..8 {
        #[rustfmt::skip]
        instructions.extend([
            0x0c00_00b4, 0x0010_0012, 0, 0x0011_e000, slot, 0x0000_4002, 4, 0, 0, 0,
            if paged { 0x0010_000a } else { 0x4001 },
            if paged { 1 } else if distinct_increments { slot + 1 } else { 7 }, // imm_atomic_iadd
        ]);
    }
    instructions.push(0x0100_003e);
    shader(0x50, &[], &[], &instructions)
}

#[allow(dead_code)]
pub fn color_and_seven_raw_atomic_views() -> Vec<u8> {
    let mut instructions = Vec::new();
    for slot in 1..8 {
        instructions.extend([0x0300_009d, 0x0011_e000, slot]);
    }
    instructions.extend([0x0300_0065, 0x0010_20f2, 0, 0x0200_0068, 1]);
    for slot in 1..8 {
        instructions.extend([
            0x0c00_00b4,
            0x0010_0012,
            0,
            0x0011_e000,
            slot,
            0x0000_4002,
            4,
            0,
            0,
            0,
            0x0000_4001,
            slot,
        ]);
    }
    instructions.extend([
        0x0800_0036,
        0x0010_20f2,
        0,
        0x4002,
        0,
        1.0f32.to_bits(),
        0,
        1.0f32.to_bits(),
        0x0100_003e,
    ]);
    shader(0x50, &[], &[("SV_Target", 0, 0)], &instructions)
}

#[allow(dead_code)]
pub fn compute_texture_atomics_with_typed_stores() -> Vec<u8> {
    let mut code = Vec::new();
    for slot in 0..3 {
        code.extend([0x0300_009d, 0x0011_e000, slot]); // RWByteAddressBuffer
    }
    for slot in 3..7 {
        code.extend([0x0400_189c, 0x0011_e000, slot, 0x4444]); // RWTexture2D<uint>
    }
    #[rustfmt::skip]
    code.extend([
        0x0400_409c, 0x0011_e000, 7, 0x4444, // RWTexture2DArray<uint>
        0x0200_0068, 2,
        0x0400_009b, 1, 1, 1,
        0x0800_0036, 0x0010_00f2, 1, 0x4002, 0, 0, 0, 0,
        0x0c00_00b4, 0x0010_0012, 0, 0x0011_e000, 7, 0x4002, 8191, 8191, 2, 0, 0x4001, 9,
        0x0d00_00a4, 0x0011_e0f2, 7, 0x4002, 0, 0, 0, 0, 0x4002, 55, 0, 0, 0,
        0x0a00_00a3, 0x0010_0022, 0, 0x4002, 0, 0, 0, 0, 0x0011_e006, 3, // read-only u3
    ]);
    for slot in 4..7 {
        #[rustfmt::skip]
        code.extend([
            0x0a00_00a3, 0x0010_0012, 1, 0x4002, 0, 0, 0, 0, 0x0011_ee46, slot,
            0x0700_001e, 0x0010_0012, 1, 0x0010_000a, 1, 0x0010_000a, 0,
            0x0700_001e, 0x0010_0012, 1, 0x0010_000a, 1, 0x4001, 1,
            0x0a00_00a4, 0x0011_e0f2, slot, 0x4002, 0, 0, 0, 0, 0x0010_0e46, 1,
        ]);
    }
    for slot in 0..3 {
        let value = if slot == 1 { 0x0010_001a } else { 0x0010_000a };
        code.extend([0x0700_00a6, 0x0011_e012, slot, 0x4001, 0, value, 0]);
    }
    code.push(0x0100_003e);
    shader(0x0005_0050, &[], &[], &code)
}

#[allow(dead_code)]
pub fn compute_grouped_texture_atomics(varying_extent: bool) -> Vec<u8> {
    #[rustfmt::skip]
    let mut code = vec![
        0x0300_00a1, 0x0010_7000, 0, // ByteAddressBuffer t0
        0x0480_009e, 0x0011_e000, 0, 4, // structured UAV with counter
        0x0300_009d, 0x0011_e000, 1,
        0x0300_009d, 0x0011_e000, 2,
    ];
    for slot in 3..8 {
        code.extend([0x0400_409c, 0x0011_e000, slot, 0x4444]); // RWTexture2DArray<uint>
    }
    for slot in 0..14 {
        code.extend([0x0400_0059, 0x0020_8e46, slot, 1]);
    }
    #[rustfmt::skip]
    code.extend([
        0x0200_0068, 3,
        0x0400_009b, 1, 1, 1,
        0x0700_00a5, 0x0010_0012, 2, 0x4001, 0, 0x0010_7006, 0,
    ]);
    for slot in 0..14 {
        code.extend([
            0x0800_001e,
            0x0010_0012,
            2,
            0x0010_000a,
            2,
            0x0020_800a,
            slot,
            0,
        ]);
    }
    #[rustfmt::skip]
    code.extend([
        0x0500_00b2, 0x0010_0012, 0, 0x0011_e000, 0,
        0x0900_00a8, 0x0011_e012, 0, 0x0010_000a, 0, 0x4001, 0, 0x0010_000a, 2,
    ]);
    for slot in 3..8 {
        if slot == 4 && !varying_extent {
            continue;
        }
        let delta = if varying_extent { slot - 3 } else { 0 };
        #[rustfmt::skip]
        code.extend([
            0x0c00_00b4, 0x0010_0012, 1, 0x0011_e000, slot, 0x4002, 8191 - delta, 2730 + delta, 2, 0, 0x4001, slot,
            0x0d00_00a4, 0x0011_e0f2, slot, 0x4002, 0, 0, 0, 0, 0x4002, slot + 10, 0, 0, 0,
        ]);
    }
    for slot in 1..3 {
        code.extend([0x0700_00a6, 0x0011_e012, slot, 0x4001, 0, 0x0010_000a, 1]);
    }
    // Layer three is outside each logical UAV, even when its neighbor is in the same shadow.
    for slot in 3..8 {
        if slot == 4 && !varying_extent {
            continue;
        }
        #[rustfmt::skip]
        code.extend([
            0x0c00_00b4, 0x0010_0012, 1, 0x0011_e000, slot, 0x4002, 0, 0, 3, 0, 0x4001, 1000,
        ]);
    }
    if !varying_extent {
        #[rustfmt::skip]
        code.extend([
            // Store the read-only layer's zero plus 17 into a writable UAV.
            0x0a00_00a3, 0x0010_00f2, 1, 0x4002, 0, 0, 0, 0, 0x0011_ee46, 4,
            0x0700_001e, 0x0010_0012, 1, 0x0010_000a, 1, 0x4001, 17,
            0x0a00_00a4, 0x0011_e0f2, 7, 0x4002, 0, 0, 0, 0, 0x0010_0e46, 1,
        ]);
    }
    code.push(0x0100_003e);
    shader(0x0005_0050, &[], &[], &code)
}

#[allow(dead_code)]
pub fn atomic_vertex_shader() -> Vec<u8> {
    vertex_uav_program(PreRasterEffect::Raw)
}

#[allow(dead_code)]
pub fn wide_atomic_vertex_shader() -> Vec<u8> {
    #[rustfmt::skip]
    let mut words = vec![
        0x0300_005f, 0x0010_10f2, 0, // dcl_input v0.xyzw
        0x0400_0067, 0x0010_20f2, 0, 1, // dcl_output_siv o0, position
    ];
    for slot in 0..64 {
        words.extend([0x0300_009d, 0x0011_e000, slot]); // dcl_uav_raw
    }
    words.extend([0x0200_0068, 1]); // dcl_temps
    words.extend([0x0500_0036, 0x0010_20f2, 0, 0x0010_1e46, 0]); // mov o0, v0
    for slot in 0..64 {
        // imm_atomic_iadd r0.x, u[slot], 0, slot + 1
        words.extend([
            0x0900_00b4,
            0x0010_0012,
            0,
            0x0011_e000,
            slot,
            0x4001,
            0,
            0x4001,
            slot + 1,
        ]);
    }
    words.push(0x0100_003e);
    shader(
        0x0001_0050,
        &[("POSITION", 0, 0)],
        &[("SV_Position", 1, 0)],
        &words,
    )
}

#[allow(dead_code)]
pub fn counted_vertex_shader() -> Vec<u8> {
    vertex_uav_program(PreRasterEffect::Counted)
}

#[allow(dead_code)]
pub fn typed_uav_vertex_shader() -> Vec<u8> {
    vertex_uav_program(PreRasterEffect::Typed)
}

fn vertex_uav_program(effect: PreRasterEffect) -> Vec<u8> {
    #[rustfmt::skip]
    let words = [
        0x0300_005f, 0x0010_10f2, 0, // dcl_input v0.xyzw
        0x0400_0067, 0x0010_20f2, 0, 1, // dcl_output_siv o0, position
        0x0300_0065, 0x0010_20f2, 1, // dcl_output color o1
        0x0300_009d, 0x0011_e000, 1, // dcl_uav_raw u1
        0x0200_0068, 1, // dcl_temps
        0x0500_0036, 0x0010_20f2, 0, 0x0010_1e46, 0, // mov o0, v0
        0x0900_00b4, 0x0010_0012, 0, 0x0011_e000, 1, 0x4001, 0, 0x4001, 1, // imm_atomic_iadd r0.x, u1, 0, 1
        0x0700_004f, 0x0010_0012, 0, 0x0010_000a, 0, 0x4001, 3, // ult r0.x, r0.x, 3
        0x0f00_0037, 0x0010_20f2, 1, 0x0010_000a, 0, // movc o1, r0.x, green, red
        0x4002, 0, 0x3f80_0000, 0, 0x3f80_0000,
        0x4002, 0x3f80_0000, 0, 0, 0x3f80_0000,
        0x0100_003e,
    ];
    let words = match effect {
        PreRasterEffect::Counted => use_structure_counter(words.to_vec()),
        PreRasterEffect::Typed => use_texture_atomics(words.to_vec()),
        PreRasterEffect::Raw => words.to_vec(),
    };
    shader(
        0x0001_0050,
        &[("POSITION", 0, 0)],
        &[("SV_Position", 1, 0), ("COLOR", 0, 1)],
        &words,
    )
}

#[allow(dead_code)]
pub fn atomic_geometry_shader() -> Vec<u8> {
    geometry_uav_program(PreRasterEffect::Raw, None)
}

#[allow(dead_code)]
pub fn counted_geometry_shader() -> Vec<u8> {
    geometry_uav_program(PreRasterEffect::Counted, None)
}

#[allow(dead_code)]
pub fn typed_uav_geometry_shader() -> Vec<u8> {
    geometry_uav_program(PreRasterEffect::Typed, None)
}

#[allow(dead_code)]
pub fn layered_atomic_geometry_shader() -> Vec<u8> {
    geometry_uav_program(PreRasterEffect::Raw, Some(1))
}

fn geometry_uav_program(effect: PreRasterEffect, layer: Option<u32>) -> Vec<u8> {
    #[rustfmt::skip]
    let mut words = vec![
        0x0100_185d, // triangle input
        0x0100_285c, // triangle strip output
        0x0200_005e, 3, // max output vertices
        0x0500_0061, 0x0020_10f2, 3, 0, 1, // position input array
        0x0400_0067, 0x0010_20f2, 0, 1, // position output
        0x0300_009d, 0x0011_e000, 1, // raw UAV at output merger slot 1
        0x0200_0068, 1, // dcl_temps
        0x0900_00b4, 0x0010_0012, 0, 0x0011_e000, 1, 0x4001, 0, 0x4001, 1, // increment once per GS invocation
    ];
    if layer.is_some() {
        words.splice(
            13..13,
            [0x0300_0065, 0x0010_20f2, 1, 0x0400_0067, 0x0010_2012, 2, 4],
        );
    }
    for row in 0..3 {
        words.extend([0x0600_0036, 0x0010_20f2, 0, 0x0020_1e46, row, 0]);
        if let Some(layer) = layer {
            words.extend([
                0x0800_0036,
                0x0010_20f2,
                1,
                0x4002,
                0,
                1f32.to_bits(),
                0,
                1f32.to_bits(),
            ]);
            words.extend([0x0500_0036, 0x0010_2012, 2, 0x4001, layer]);
        }
        words.push(0x0100_0013);
    }
    words.push(0x0100_003e);
    let mut output = vec![("SV_Position", 1, 0)];
    if layer.is_some() {
        output.extend([("COLOR", 0, 1), ("SV_RenderTargetArrayIndex", 4, 2)]);
    }
    let words = match effect {
        PreRasterEffect::Counted => use_structure_counter(words),
        PreRasterEffect::Typed => use_texture_atomics(words),
        PreRasterEffect::Raw => words,
    };
    shader(0x0002_0050, &[("SV_Position", 1, 0)], &output, &words)
}

fn use_structure_counter(mut words: Vec<u32>) -> Vec<u32> {
    let declaration = words.iter().position(|&word| word == 0x0300_009d).unwrap();
    words.splice(
        declaration..declaration + 3,
        [0x0480_009e, 0x0011_e000, 1, 4],
    );
    let atomic = words.iter().position(|&word| word == 0x0900_00b4).unwrap();
    words.splice(
        atomic..atomic + 9,
        [0x0500_00b2, 0x0010_0012, 0, 0x0011_e000, 1],
    );
    words
}

fn use_texture_atomics(mut words: Vec<u32>) -> Vec<u32> {
    let declaration = words.iter().position(|&word| word == 0x0300_009d).unwrap();
    words.splice(
        declaration..declaration + 3,
        [0x0401_189c, 0x0011_e000, 1, 0x4444],
    );
    let atom = words
        .iter()
        .position(|&word| word == 0x0900_00b4 || word == 0x0700_00ad)
        .unwrap();
    let size = (words[atom] >> 24) as usize;
    let address = atom + size - 4;
    let texel = words[address + 1] / 4;
    words[atom] += 3 << 24;
    words.splice(address..address + 2, [0x0000_4002, texel, 0, 0, 0]);
    words.insert(atom + size + 3, 0x0100_40be); // sync_uglobal
    words
}

#[allow(dead_code)]
pub fn shared_graphics_texture_uav_pixel_shader() -> Vec<u8> {
    shader(
        0x50,
        &[],
        &[],
        &[
            0x0400_189c,
            0x0011_e000,
            1,
            0x4444,
            0x0200_0068,
            1,
            0x0c00_00b4,
            0x0010_0012,
            0,
            0x0011_e000,
            1,
            0x0000_4002,
            0,
            0,
            0,
            0,
            0x0000_4001,
            1,
            0x0100_003e,
        ],
    )
}

#[allow(dead_code)]
pub fn compute_sparse_volume_alias(null_x: u32, z: u32) -> Vec<u8> {
    #[rustfmt::skip]
    let code = [
        0x0400_289c, 0x0011_e000, 0, 0x4444,
        0x0400_289c, 0x0011_e000, 1, 0x4444,
        0x0300_009d, 0x0011_e000, 2,
        0x0400_009b, 1, 1, 1,
        0x0200_0068, 1,
        0x0a00_00a4, 0x0011_e0f2, 0, 0x4002, 1, 1, z, 0, 0x4001, 99,
        0x0a00_00a3, 0x0010_0012, 0, 0x4002, 1, 1, z, 0, 0x0011_e006, 1,
        0x0a00_00a4, 0x0011_e0f2, 0, 0x4002, null_x, 1, z, 0, 0x4001, 7,
        0x0a00_00a3, 0x0010_0022, 0, 0x4002, null_x, 1, z, 0, 0x0011_e006, 0,
        0x0a00_00a3, 0x0010_0042, 0, 0x4002, 2, 1, z, 0, 0x0011_e006, 1,
        0x0700_00a6, 0x0011_e072, 2, 0x4001, 0, 0x0010_0e46, 0,
        0x0100_003e,
    ];
    shader(0x0005_0050, &[], &[], &code)
}

#[allow(dead_code)]
pub fn compute_write_arguments(words: &[u32]) -> Vec<u8> {
    let mut code = vec![0x0300_009d, 0x0011_e000, 0, 0x0400_009b, 1, 1, 1];
    for (i, &word) in words.iter().enumerate() {
        code.extend([
            0x0700_00a6,
            0x0011_e012,
            0,
            0x0000_4001,
            i as u32 * 4,
            0x0000_4001,
            word,
        ]);
    }
    code.push(0x0100_003e);
    shader(0x0005_0050, &[], &[], &code)
}

#[allow(dead_code)]
pub fn store_root_word() -> Vec<u8> {
    #[rustfmt::skip]
    let instructions = [
        0x0400_0059, 0x0020_8e46, 0, 1, // dcl_constantbuffer cb0[1]
        0x0300_009d, 0x0011_e000, 0, // dcl_uav_raw u0
        0x0400_009b, 1, 1, 1,
        0x0800_00a6, 0x0011_e012, 0, 0x0000_4001, 0, 0x0020_800a, 0, 0,
        0x0100_003e,
    ];
    shader(0x0005_0050, &[], &[], &instructions)
}

#[allow(dead_code)]
pub fn indirect_storage_pair() -> Vec<u8> {
    // u0[0] = t0[0]; atomic_add(u1[0], 7). The addresses can alias.
    #[rustfmt::skip]
    let instructions = [
        0x0300_00a1, 0x0010_7000, 0,
        0x0300_009d, 0x0011_e000, 0,
        0x0300_009d, 0x0011_e000, 1,
        0x0200_0068, 1,
        0x0400_009b, 1, 1, 1,
        0x0700_00a5, 0x0010_0012, 0, 0x4001, 0, 0x0010_7006, 0,
        0x0700_00a6, 0x0011_e012, 0, 0x4001, 0, 0x0010_000a, 0,
        0x0700_00ad, 0x0011_e000, 1, 0x4001, 0, 0x4001, 7,
        0x0100_003e,
    ];
    shader(0x0005_0050, &[], &[], &instructions)
}

#[allow(dead_code)]
pub fn indirect_storage_draw() -> (Vec<u8>, Vec<u8>) {
    // Both stages use t0 as their color factor. Each covered fragment also
    // increments the first word of u1 to expose skipped or duplicated records.
    #[rustfmt::skip]
    let vs = [
        0x0300_00a1, 0x0010_7000, 0,
        0x0300_005f, 0x0010_10f2, 0,
        0x0300_005f, 0x0010_10f2, 1,
        0x0400_0067, 0x0010_20f2, 0, 1,
        0x0300_0065, 0x0010_20f2, 1,
        0x0500_0036, 0x0010_20f2, 0, 0x0010_1e46, 0,
        0x0700_00a5, 0x0010_20f2, 1, 0x4001, 0, 0x0010_7e46, 0,
        0x0100_003e,
    ];
    #[rustfmt::skip]
    let ps = [
        0x0300_00a1, 0x0010_7000, 0,
        0x0300_009d, 0x0011_e000, 1,
        0x0400_2064, 0x0010_10f2, 0, 1,
        0x0300_1062, 0x0010_10f2, 1,
        0x0300_0065, 0x0010_20f2, 0,
        0x0200_0068, 1,
        0x0700_00a5, 0x0010_00f2, 0, 0x4001, 0, 0x0010_7e46, 0,
        0x0700_0038, 0x0010_20f2, 0, 0x0010_1e46, 1, 0x0010_0e46, 0,
        0x0700_00ad, 0x0011_e000, 1, 0x4001, 0, 0x4001, 1,
        0x0100_003e,
    ];
    let varyings = [("SV_Position", 1, 0), ("COLOR", 0, 1)];
    (
        shader(
            0x0001_0050,
            &[("POSITION", 0, 0), ("COLOR", 0, 1)],
            &varyings,
            &vs,
        ),
        shader(0x50, &varyings, &[("SV_Target", 0, 0)], &ps),
    )
}

/// SM4 geometry counts for one eight-component stream. A 128 vertex
/// invocation reaches the 1,024 scalar limit without a large shader blob.
#[allow(dead_code)]
pub fn geometry_output_count(input: u32, count: u32) -> Vec<u8> {
    let primitive = match input {
        1 => 1,
        4 => 6,
        6 => 7,
        _ => unreachable!(),
    };
    let io = [("SV_Position", 1, 0), ("COLOR", 0, 1)];
    #[rustfmt::skip]
    let program=[
        0x0100_005d | (primitive<<11),
        0x0100_085c,0x0200_005e,count,
        0x0500_0061,0x0020_10f2,input,0,1,
        0x0400_005f,0x0020_10f2,input,1,
        0x0400_0067,0x0010_20f2,0,1,
        0x0300_0065,0x0010_20f2,1,
        0x0200_0068,1, // dcl_temps 1
        0x0500_0036,0x0010_0012,0,0x4001,count,
        0x0100_0030, // loop
        0x0600_0036,0x0010_20f2,0,0x0020_1e46,input-1,0,
        0x0600_0036,0x0010_20f2,1,0x0020_1e46,input-1,1,
        0x0100_0013, // emit
        0x0700_001e,0x0010_0012,0,0x0010_000a,0,0x4001,u32::MAX,
        0x0300_0003,0x0010_000a,0, // breakc_z
        0x0100_0016,
        0x0100_003e,
    ];
    shader(0x0002_0040, &io, &io, &program)
}

#[allow(dead_code)]
pub fn sm41_rounding_shader() -> Vec<u8> {
    // Red and green straddle half an RGBA8 least significant bit. Blue
    // multiplies a denormal by 2^126, alpha uses the smallest normal.
    #[rustfmt::skip]
    let instructions=[
        0x0300_0065,0x0010_20f2,0,
        0x0d00_0038,0x0010_20f2,0,
        0x4002,(0.49f32/255.).to_bits(),(0.51f32/255.).to_bits(),0x0040_0000,0x0080_0000,
        0x4002,1f32.to_bits(),1f32.to_bits(),0x7e80_0000,0x7e80_0000,
        0x0100_003e,
    ];
    shader(0x41, &[], &[("SV_Target", 0, 0)], &instructions)
}
