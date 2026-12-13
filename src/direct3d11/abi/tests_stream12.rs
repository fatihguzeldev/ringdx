use super::*;

pub(super) fn cases() -> impl Iterator<Item = (PointerWidth, bool)> {
    [PointerWidth::Bits32, PointerWidth::Bits64]
        .into_iter()
        .flat_map(|width| [(width, false), (width, true)])
}

pub(super) fn device2(h: &mut Guest, p: &mut Process, gpu: &mut impl Renderer, device: u64) -> u64 {
    let output = h.base + 64;
    let iid = h.base + h.memory.len() as u64;
    h.memory.extend(Interface::Device12_2.iid());
    ready(p.invoke(h, gpu, device, 0, &[iid, output])).unwrap();
    memory::pointer(h, output).unwrap()
}

// The fixtures contain pointer-sized records and arrays of 32-bit values.
// Use nonzero padding to distinguish x64 word alignment from field alignment.
pub(super) fn store(h: &mut Guest, records: &[(u32, &[u64])]) -> u64 {
    let width = memory::pointer_bytes(h);
    let mut bytes = Vec::new();
    for &(tag, fields) in records {
        bytes.extend(tag.to_le_bytes());
        let stride = if matches!(tag, 0..=6 | 12 | 19 | 24 | 25 | 29) {
            width
        } else {
            4
        };
        bytes.resize(bytes.len().next_multiple_of(stride), 0xad);
        for &field in fields {
            bytes.extend_from_slice(&field.to_le_bytes()[..stride]);
        }
        bytes.resize(bytes.len().next_multiple_of(width), 0xce);
    }
    let desc = h.base + h.memory.len() as u64;
    let data = desc + (2 * width) as u64;
    h.memory
        .extend_from_slice(&(bytes.len() as u64).to_le_bytes()[..width]);
    h.memory.extend_from_slice(&data.to_le_bytes()[..width]);
    h.memory.extend(bytes);
    desc
}

#[test]
fn malformed_streams_cannot_publish_a_pipeline_or_touch_nested_pointers() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut h = Guest::new(width);
        let mut p = Process::new(factory());
        let out = h.base + 64;
        let iid = h.store(96, &Interface::PipelineState12.iid());
        p.bind_d3d12_device(&mut h, &Backend, 0, out).unwrap();
        let original = memory::pointer(&h, out).unwrap();
        let device = device2(&mut h, &mut p, &mut Backend, original);
        let count = h.interfaces.len();
        for desc in [
            store(&mut h, &[]),
            store(&mut h, &[(6, &[0, 0]), (1, &[0, 0])]),
            store(&mut h, &[(1, &[1, 64]), (6, &[1, 64])]),
            store(&mut h, &[(6, &[1, 64]), (9, &[0]), (9, &[0])]),
            store(&mut h, &[(6, &[1, 64]), (0, &[0]), (29, &[1, 64])]),
            store(&mut h, &[(29, &[1, 64]), (6, &[1, 64]), (0, &[1])]),
            store(&mut h, &[(29, &[1, 64]), (29, &[1, 64]), (6, &[1, 64])]),
            store(&mut h, &[(24, &[1, 64]), (1, &[1, 64])]),
            store(&mut h, &[(25, &[1, 64]), (6, &[1, 64])]),
            store(&mut h, &[(25, &[1, 64]), (5, &[1, 64])]),
            store(&mut h, &[(25, &[1, 64]), (24, &[0, 64])]),
            store(&mut h, &[(25, &[1, 64]), (12, &[1, 1])]),
            store(&mut h, &[(25, &[1, 64]), (13, &[1])]),
            store(&mut h, &[(6, &[1, 64]), (11, &[0; 13]), (21, &[0; 14])]),
            store(&mut h, &[(6, &[1])]),
            store(&mut h, &[(u32::MAX, &[])]),
        ] {
            assert_eq!(
                ready(p.invoke(&mut h, &mut Backend, device, 47, &[desc, iid, out])),
                Err(Error::INVALID_ARGUMENT)
            );
            assert_eq!(h.interfaces.len(), count);
        }
    }
}

#[test]
fn mesh_stream_records_dispatch_through_both_native_guest_frames() {
    const MESH: &[u8] = include_bytes!("../../../tests/support/dxil/triangle.ms.dxil");
    const PIXEL: &[u8] = include_bytes!("../../../tests/support/dxil/tint.ps.dxil");
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut h = Guest::new(width);
        h.memory.resize(8192, 0);
        let mut p = Process::new(factory());
        let out = h.base + 64;
        let root_iid = h.store(96, &Interface::RootSignature12.iid());
        let pso_iid = h.store(112, &Interface::PipelineState12_1.iid());
        let allocator_iid = h.store(128, &Interface::CommandAllocator12.iid());
        let list_iid = h.store(144, &Interface::GraphicsCommandList12_6.iid());
        let code = h.store(
            192,
            &[
                u32::from_le_bytes(*b"DXBC"),
                0,
                0,
                0,
                0,
                1,
                68,
                1,
                36,
                u32::from_le_bytes(*b"RTS0"),
                24,
                1,
                0,
                0,
                0,
                0,
                0,
            ]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect::<Vec<_>>(),
        );
        let mesh = h.store(1024, MESH);
        let pixel = h.store(4096, PIXEL);
        p.bind_d3d12_device(&mut h, &Backend, 0, out).unwrap();
        let original = memory::pointer(&h, out).unwrap();
        let device = device2(&mut h, &mut p, &mut Backend, original);
        macro_rules! create {
            ($slot:expr,$args:expr) => {{
                ready(p.invoke(&mut h, &mut Backend, device, $slot, $args)).unwrap();
                memory::pointer(&h, out).unwrap()
            }};
        }
        let root = create!(16, &[0, code, 68, root_iid, out]);
        let desc = store(
            &mut h,
            &[
                (0, &[root]),
                (25, &[mesh, MESH.len() as u64]),
                (2, &[pixel, PIXEL.len() as u64]),
                (15, &[28, 0, 0, 0, 0, 0, 0, 0, 1]),
            ],
        );
        let pipeline = create!(47, &[desc, pso_iid, out]);
        // The pipeline exposes its original root identity. Retrieve a
        // complete, independently reusable container after dropping the
        // caller's first reference and overwriting the creation bytes.
        let expected = crate::shaders::dxbc::root_container(&h.memory[236..260]).unwrap();
        h.memory[192..260].fill(0xcc);
        let iid = h.store(288, &Interface::RootSignature12_1.iid());
        assert_eq!(
            ready(p.invoke(&mut h, &mut Backend, pipeline, 9, &[pso_iid, out])),
            Err(NO_INTERFACE)
        );
        ready(p.invoke(&mut h, &mut Backend, pipeline, 9, &[iid, out])).unwrap();
        let retrieved = memory::pointer(&h, out).unwrap();
        assert_eq!(
            h.interface(root).unwrap().id,
            h.interface(retrieved).unwrap().id
        );
        ready(p.invoke(&mut h, &mut Backend, root, 2, &[])).unwrap();
        let size = ready(p.invoke(&mut h, &mut Backend, retrieved, 8, &[])).unwrap();
        assert_eq!(size, 68);
        assert_eq!(
            ready(p.invoke(&mut h, &mut Backend, retrieved, 9, &[code, size - 1])),
            Err(Error::INVALID_ARGUMENT)
        );
        assert_eq!(h.memory[192..260], [0xcc; 68]);
        ready(p.invoke(&mut h, &mut Backend, retrieved, 9, &[code, size])).unwrap();
        assert_eq!(&h.memory[192..260], expected.as_slice());
        ready(p.invoke(&mut h, &mut Backend, retrieved, 2, &[])).unwrap();
        let root = create!(16, &[0, code, size, root_iid, out]);
        // Feed that standalone container straight back to a mesh stream.
        let serialized = store(
            &mut h,
            &[
                (29, &[code, size]),
                (25, &[mesh, MESH.len() as u64]),
                (2, &[pixel, PIXEL.len() as u64]),
                (15, &[28, 0, 0, 0, 0, 0, 0, 0, 1]),
            ],
        );
        let pipeline = create!(47, &[serialized, pso_iid, out]);
        h.memory[192..260].fill(0xcc);
        let allocator = create!(9, &[0, allocator_iid, out]);
        let list = create!(12, &[0, 0, allocator, pipeline, list_iid, out]);
        ready(p.invoke(&mut h, &mut Backend, list, 30, &[root])).unwrap();
        ready(p.invoke(&mut h, &mut Backend, list, 11, &[pipeline])).unwrap();
        ready(p.invoke(&mut h, &mut Backend, list, 30, &[root])).unwrap();
        let dispatch = frame(&mut h, 512, &[list, 2, 1, 1], None);
        let done = ready(p.invoke_frame(&mut h, &mut Backend, 79, dispatch)).unwrap();
        assert_eq!(
            done.x86_stack_argument_bytes,
            if width == PointerWidth::Bits32 { 16 } else { 0 }
        );
        ready(p.invoke(&mut h, &mut Backend, list, 9, &[])).unwrap();

        // ClearState optionally restores the PSO, never the root arguments.
        let cleared = create!(12, &[0, 0, allocator, pipeline, list_iid, out]);
        ready(p.invoke(&mut h, &mut Backend, cleared, 30, &[root])).unwrap();
        ready(p.invoke(&mut h, &mut Backend, cleared, 11, &[pipeline])).unwrap();
        ready(p.invoke(&mut h, &mut Backend, cleared, 79, &[1, 1, 1])).unwrap();
        assert_eq!(
            ready(p.invoke(&mut h, &mut Backend, cleared, 9, &[])),
            Err(Error::INVALID_ARGUMENT)
        );

        // Buffer and signature are valid. Only the pipeline family is wrong.
        let signature_iid = h.store(320, &Interface::CommandSignature12.iid());
        let buffer_iid = h.store(336, &Interface::Resource12.iid());
        let signature_desc = h.store(352, &16u32.to_le_bytes());
        h.store(356, &1u32.to_le_bytes());
        let w = memory::pointer_bytes(&h);
        h.store(360, &(h.base + 384).to_le_bytes()[..w]);
        let signature = create!(41, &[signature_desc, 0, signature_iid, out]);
        let heap = h.store(400, &1u32.to_le_bytes());
        let resource = h.store(
            432,
            &[1u32, 0, 0, 0, 16, 0, 1, 0x10001, 0, 1, 0, 1, 0, 0]
                .into_iter()
                .flat_map(u32::to_le_bytes)
                .collect::<Vec<_>>(),
        );
        let buffer = create!(27, &[heap, 0, resource, 0x200, 0, buffer_iid, out]);
        h.store(384, &10u32.to_le_bytes());
        h.store(352, &12u32.to_le_bytes());
        let dispatch_mesh = create!(41, &[signature_desc, 0, signature_iid, out]);
        let indirect = create!(12, &[0, 0, allocator, pipeline, list_iid, out]);
        ready(p.invoke(&mut h, &mut Backend, indirect, 30, &[root])).unwrap();
        ready(p.invoke(
            &mut h,
            &mut Backend,
            indirect,
            59,
            &[dispatch_mesh, 1, buffer, 4, buffer, 0],
        ))
        .unwrap();
        ready(p.invoke(&mut h, &mut Backend, indirect, 9, &[])).unwrap();

        for (slot, args) in [
            (12, &[3, 1, 0, 0][..]),
            (13, &[3, 1, 0, 0, 0]),
            (59, &[signature, 1, buffer, 0, 0, 0]),
            (59, &[dispatch_mesh, 1, buffer, 8, 0, 0]),
            (79, &[65536, 0, 1]),
            (79, &[4096, 1025, 1]),
        ] {
            let bad = create!(12, &[0, 0, allocator, pipeline, list_iid, out]);
            ready(p.invoke(&mut h, &mut Backend, bad, 30, &[root])).unwrap();
            ready(p.invoke(&mut h, &mut Backend, bad, slot, args)).unwrap();
            assert_eq!(
                ready(p.invoke(&mut h, &mut Backend, bad, 9, &[])),
                Err(Error::INVALID_ARGUMENT)
            );
        }
    }
}
