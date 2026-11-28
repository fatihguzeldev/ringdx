use ringdx::{
    direct3d::{
        DeviceClass, Direct3d, Direct3dError, Direct3dRequest as Q, Direct3dResponse as A,
        ExecuteData, Handle, Stream, StridedVertices, Version,
    },
    directdraw::{self, DirectDraw, SurfaceDesc, caps, cooperative},
    graphics::{Command, Graphics, PixelFormat, Rect, Topology},
};

const DIFFUSE_TL: u32 = 0x044;
const XYZ: u32 = 2;

struct Fixture {
    graphics: Graphics,
    draw: DirectDraw,
    d3d: Direct3d,
    device: Handle,
    target: directdraw::Handle,
}

impl Fixture {
    fn new(version: Version) -> Self {
        let mut graphics = Graphics::new();
        let mut draw = DirectDraw::default();
        let factory = draw.create_factory(directdraw::Version::V7).unwrap().handle;
        draw.set_cooperative_level(factory, None, cooperative::NORMAL)
            .unwrap();
        let target = draw
            .create_surface(
                &mut graphics,
                factory,
                SurfaceDesc::simple(32, 16, PixelFormat::Argb8888, caps::DEVICE_3D),
            )
            .unwrap();
        let mut d3d = Direct3d::new();
        let A::Device(view) = d3d
            .call(
                Q::CreateDevice {
                    target,
                    version,
                    class: DeviceClass::Hal,
                },
                &mut graphics,
                &mut draw,
            )
            .unwrap()
        else {
            panic!("device view");
        };
        Self {
            graphics,
            draw,
            d3d,
            device: view.handle,
            target,
        }
    }

    fn call(&mut self, request: Q) -> A {
        self.d3d
            .call(request, &mut self.graphics, &mut self.draw)
            .unwrap()
    }

    fn handle(&mut self, request: Q) -> Handle {
        let A::Handle(handle) = self.call(request) else {
            panic!("handle response");
        };
        handle
    }

    fn number(&mut self, request: Q) -> u32 {
        let A::Number(number) = self.call(request) else {
            panic!("number response");
        };
        number
    }
}

fn vertices(with_texture_coordinates: bool) -> Vec<u8> {
    let mut bytes = Vec::new();
    for [x, y] in [[1.0_f32, 1.0], [8.0, 1.0], [1.0, 8.0]] {
        for value in [x, y, 0.25, 1.0] {
            bytes.extend(value.to_le_bytes());
        }
        bytes.extend(0xff80_4000_u32.to_le_bytes());
        if with_texture_coordinates {
            bytes.extend(0_u32.to_le_bytes()); // specular
            bytes.extend(0.5_f32.to_le_bytes());
            bytes.extend(0.5_f32.to_le_bytes());
        }
    }
    bytes
}

#[test]
fn legacy_execute_uses_the_directdraw_backing_and_rejects_partial_execution() {
    let mut fixture = Fixture::new(Version::V1);
    let device = fixture.device;
    let target = fixture
        .draw
        .surface_for_draw(fixture.target)
        .unwrap()
        .texture;
    let mut valid = vertices(true);
    valid.extend([3, 8, 1, 0, 0, 0, 1, 0, 2, 0, 0, 0]);
    valid.extend([11, 0, 0, 0]);

    let packet = fixture.handle(Q::CreateExecuteBuffer {
        byte_length: valid.len(),
    });
    fixture.call(Q::LockExecuteBuffer { buffer: packet });
    fixture.call(Q::UnlockExecuteBuffer {
        buffer: packet,
        bytes: valid,
    });
    fixture.call(Q::SetExecuteData {
        buffer: packet,
        data: ExecuteData {
            vertex_count: 3,
            instruction_offset: 96,
            instruction_length: 16,
            ..ExecuteData::default()
        },
    });
    assert!(matches!(
        fixture.call(Q::ValidateExecuteBuffer { buffer: packet }),
        A::ExecuteValidation(None)
    ));
    fixture.call(Q::OptimizeExecuteBuffer { buffer: packet });
    fixture.call(Q::Execute {
        device,
        buffer: packet,
        viewport: None,
    });
    let commands = fixture.graphics.take_commands();
    let [Command::Draw(draw)] = commands.as_slice() else {
        panic!("ordered shared draw");
    };
    assert_eq!(draw.target.id(), target.id());
    assert_eq!(draw.indices, [0, 1, 2]);
    assert_eq!(draw.vertices[0].position, [-0.90625, 0.8125, 0.25, 1.0]);

    let mut invalid = vertices(true);
    invalid.extend([3, 8, 1, 0, 0, 0, 1, 0, 2, 0, 0, 0]);
    invalid.extend([4, 8, 1, 0, 9, 0, 0, 0, 1, 0, 0, 0, 11, 0, 0, 0]);
    let buffer = fixture.handle(Q::CreateExecuteBuffer {
        byte_length: invalid.len(),
    });
    fixture.call(Q::LockExecuteBuffer { buffer });
    fixture.call(Q::UnlockExecuteBuffer {
        buffer,
        bytes: invalid,
    });
    fixture.call(Q::SetExecuteData {
        buffer,
        data: ExecuteData {
            vertex_count: 3,
            instruction_offset: 96,
            instruction_length: 28,
            ..ExecuteData::default()
        },
    });
    let error = fixture
        .d3d
        .call(
            Q::Execute {
                device,
                buffer,
                viewport: None,
            },
            &mut fixture.graphics,
            &mut fixture.draw,
        )
        .unwrap_err();
    assert_eq!(error, Direct3dError::INVALID_MATRIX);
    assert!(fixture.graphics.take_commands().is_empty());
    let A::Statistics(stats) = fixture.call(Q::GetStats { device }) else {
        panic!("stats");
    };
    assert_eq!(stats.triangles_drawn, 1);
}

#[test]
fn zero_offset_execute_branch_exits_before_later_draws() {
    let mut fixture = Fixture::new(Version::V1);
    let device = fixture.device;
    let mut bytes = vertices(true);
    bytes.extend([12, 16, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    bytes.extend([3, 8, 1, 0, 0, 0, 1, 0, 2, 0, 0, 0, 11, 0, 0, 0]);
    let buffer = fixture.handle(Q::CreateExecuteBuffer {
        byte_length: bytes.len(),
    });
    fixture.call(Q::LockExecuteBuffer { buffer });
    fixture.call(Q::UnlockExecuteBuffer { buffer, bytes });
    fixture.call(Q::SetExecuteData {
        buffer,
        data: ExecuteData {
            vertex_count: 3,
            instruction_offset: 96,
            instruction_length: 36,
            ..ExecuteData::default()
        },
    });
    fixture.call(Q::Execute {
        device,
        buffer,
        viewport: None,
    });
    assert!(fixture.graphics.take_commands().is_empty());
    let A::Statistics(stats) = fixture.call(Q::GetStats { device }) else {
        panic!("stats");
    };
    assert_eq!(stats.triangles_drawn, 0);
}

#[test]
fn v2_indexed_immediate_sequences_are_atomic_and_preserve_order() {
    let mut fixture = Fixture::new(Version::V2);
    let device = fixture.device;
    fixture.call(Q::BeginScene { device });
    fixture.call(Q::Begin {
        device,
        primitive: 4,
        vertex_type: 3,
        indexed_vertices: Some(vertices(true)),
    });
    for index in [0, 1, 2] {
        fixture.call(Q::Index { device, index });
    }
    fixture.call(Q::End { device });
    fixture.call(Q::EndScene { device });
    let commands = fixture.graphics.take_commands();
    let [Command::Draw(draw)] = commands.as_slice() else {
        panic!("immediate draw");
    };
    assert_eq!(draw.topology, Topology::TriangleList);
    assert_eq!(draw.indices, [0, 1, 2]);

    fixture.call(Q::Begin {
        device,
        primitive: 4,
        vertex_type: 3,
        indexed_vertices: Some(vertices(true)),
    });
    fixture.call(Q::Index { device, index: 0 });
    assert_eq!(
        fixture
            .d3d
            .call(Q::End { device }, &mut fixture.graphics, &mut fixture.draw)
            .unwrap_err(),
        Direct3dError::INVALID_PARAMETERS,
    );
    assert!(fixture.graphics.take_commands().is_empty());
}

#[test]
fn v3_strided_draw_and_cached_vertex_buffer_have_equal_geometry() {
    let mut fixture = Fixture::new(Version::V3);
    let device = fixture.device;
    let source = [[-0.5_f32, 0.5, 0.25], [0.5, 0.5, 0.25], [-0.5, -0.5, 0.25]];
    let packed: Vec<_> = source
        .into_iter()
        .flatten()
        .flat_map(f32::to_le_bytes)
        .collect();
    let padded: Vec<_> = source
        .into_iter()
        .flat_map(|v| v.into_iter().chain([1234.0]).flat_map(f32::to_le_bytes))
        .collect();
    fixture.call(Q::DrawPrimitiveStrided {
        device,
        primitive: 4,
        fvf: XYZ,
        streams: StridedVertices {
            position: Some(Stream {
                bytes: padded,
                stride: 16,
            }),
            ..StridedVertices::default()
        },
        count: 3,
        indices: Some(vec![0, 1, 2]),
    });
    let buffer = fixture.handle(Q::CreateVertexBuffer {
        fvf: XYZ,
        count: 3,
        caps: 0,
    });
    fixture.call(Q::LockVertexBuffer {
        buffer,
        discard: true,
    });
    fixture.call(Q::UnlockVertexBuffer {
        buffer,
        bytes: packed,
    });
    fixture.call(Q::OptimizeVertexBuffer { buffer });
    fixture.call(Q::DrawVertexBuffer {
        device,
        buffer,
        primitive: 4,
        start: 0,
        count: 3,
        indices: Some(vec![0, 1, 2]),
    });
    let commands = fixture.graphics.take_commands();
    let [Command::Draw(strided), Command::Draw(buffer)] = commands.as_slice() else {
        panic!("strided and vb draws");
    };
    assert_eq!(strided.vertices, buffer.vertices);
    assert_eq!(strided.indices, buffer.indices);
}

#[test]
fn v7_explicit_state_block_applies_only_recorded_state_in_order() {
    let mut fixture = Fixture::new(Version::V7);
    let device = fixture.device;
    fixture.call(Q::BeginStateBlock { device });
    fixture.call(Q::SetRenderState {
        device,
        state: 22,
        value: 1,
    });
    assert_eq!(fixture.number(Q::GetRenderState { device, state: 22 }), 3);
    let block = fixture.number(Q::EndStateBlock { device });
    assert_eq!(fixture.number(Q::GetRenderState { device, state: 22 }), 3);

    fixture.call(Q::SetRenderState {
        device,
        state: 27,
        value: 1,
    });
    fixture.call(Q::ApplyStateBlock { device, block });
    assert_eq!(fixture.number(Q::GetRenderState { device, state: 22 }), 1);
    assert_eq!(fixture.number(Q::GetRenderState { device, state: 27 }), 1);
    fixture.call(Q::Clear {
        device,
        rectangles: vec![Rect::new(2, 1, 6, 8)],
        color: Some(0xff_ff00ff),
        depth: None,
        stencil: None,
    });
    fixture.call(Q::DrawPrimitive {
        device,
        primitive: 4,
        fvf: DIFFUSE_TL,
        vertices: vertices(false),
        count: 3,
        stride: None,
        indices: None,
    });
    let commands = fixture.graphics.take_commands();
    let [Command::Clear(clear), Command::Draw(draw)] = commands.as_slice() else {
        panic!("ordered clear and draw");
    };
    assert_eq!(clear.target.as_ref().unwrap().id(), draw.target.id());
    assert_eq!(clear.rects, [Rect::new(2, 1, 6, 8)]);
    assert_eq!(draw.state.cull_mode, 1);
    assert!(draw.state.blend.is_some());
}
