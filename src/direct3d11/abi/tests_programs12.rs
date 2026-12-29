use super::*;

fn data(h: &mut Guest, bytes: &[u8]) -> u64 {
    let at = h.memory.len().next_multiple_of(8);
    h.memory.resize(at, 0xad);
    h.memory.extend_from_slice(bytes);
    h.base + at as u64
}
fn words(h: &mut Guest, values: &[u32]) -> u64 {
    data(
        h,
        &values
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect::<Vec<_>>(),
    )
}
fn ptrs(h: &mut Guest, values: &[u64]) -> u64 {
    let n = memory::pointer_bytes(h);
    data(
        h,
        &values
            .iter()
            .flat_map(|v| v.to_le_bytes().into_iter().take(n))
            .collect::<Vec<_>>(),
    )
}
fn name(h: &mut Guest, key: &str) -> u64 {
    data(
        h,
        &key.encode_utf16()
            .chain([0])
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>(),
    )
}
fn patch(h: &mut Guest, addr: u64, v: u64) {
    let n = memory::pointer_bytes(h);
    h.store((addr - h.base) as usize, &v.to_le_bytes()[..n]);
}
fn library(h: &mut Guest, alias: u64, bytes: &[u8]) -> u64 {
    let shader = data(h, bytes);
    let wildcard = name(h, "*");
    let rename = ptrs(h, &[alias, wildcard, 0]);
    ptrs(h, &[shader, bytes.len() as u64, 1, rename])
}
fn descriptor(h: &mut Guest, kind: u32, count: u32, base: u64) -> u64 {
    let w = memory::pointer_bytes(h);
    let mut bytes = kind.to_le_bytes().to_vec();
    bytes.extend(count.to_le_bytes());
    bytes.extend(&base.to_le_bytes()[..w]);
    data(h, &bytes)
}

#[test]
fn partial_graphics_collections_link_after_guest_memory_is_retired() {
    const VS: &[u8] = include_bytes!("../../../tests/support/dxil/passthrough.vs.dxil");
    const PS: &[u8] = include_bytes!("../../../tests/support/dxil/tint.ps.dxil");
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut h = Guest::new(width);
        let w = memory::pointer_bytes(&h);
        let mut p = Process::new(factory());
        let out = h.base + 64;
        p.bind_d3d12_device(&mut h, &Backend, 0, out).unwrap();
        let d = memory::pointer(&h, out).unwrap();
        let si = data(&mut h, &Interface::StateObject12.iid());
        let pi = data(&mut h, &Interface::StateObjectProperties12_2.iid());
        let ri = data(&mut h, &Interface::RootSignature12_1.iid());
        let ai = data(&mut h, &Interface::CommandAllocator12.iid());
        let li = data(&mut h, &Interface::GraphicsCommandList12_10.iid());
        macro_rules! call {
            ($obj:expr,$slot:expr,$args:expr) => {
                ready(p.invoke(&mut h, &mut Backend, $obj, $slot, $args))
            };
        }
        macro_rules! create {
            ($obj:expr,$slot:expr,$args:expr) => {{
                call!($obj, $slot, $args).unwrap();
                memory::pointer(&h, out).unwrap()
            }};
        }
        let serialized = crate::shaders::dxbc::root_container(
            &[1u32, 0, 0, 0, 0, 1]
                .into_iter()
                .flat_map(u32::to_le_bytes)
                .collect::<Vec<_>>(),
        )
        .unwrap();
        let code = data(&mut h, &serialized);
        let root = create!(d, 16, &[0, code, serialized.len() as u64, ri, out]);
        let vs = name(&mut h, "vertex");
        let ps = name(&mut h, "pixel");
        let pre = name(&mut h, "pre");
        let shade = name(&mut h, "shade");
        let final_name = name(&mut h, "draw");
        let start = h.memory.len();
        let gl = ptrs(&mut h, &[root]);
        let vertex = library(&mut h, vs, VS);
        let pixel = library(&mut h, ps, PS);
        let position = data(&mut h, b"POSITION\0");
        let color = data(&mut h, b"COLOR\0");
        let mut elements = Vec::new();
        for (semantic, offset) in [(position, 0), (color, 16)] {
            elements.extend_from_slice(&semantic.to_le_bytes()[..w]);
            elements.extend(
                [0, 2u32, 0, offset, 0, 0]
                    .into_iter()
                    .flat_map(u32::to_le_bytes),
            );
        }
        let inputs = data(&mut h, &elements);
        let layout = ptrs(&mut h, &[inputs, 2]);
        let topology = words(&mut h, &[3]);
        let formats = words(&mut h, &[28, 0, 0, 0, 0, 0, 0, 0, 1]);
        let mut declaration = color.to_le_bytes()[..w].to_vec();
        declaration.extend([0, 0, 0, 0, 0, 4, 0, 0]);
        let semantic = data(&mut h, &declaration);
        let signature = ptrs(&mut h, &[semantic, 1]);
        let table = ptrs(
            &mut h,
            &[
                37, 0, 37, 0, 1, gl, 5, vertex, 5, pixel, 19, layout, 21, topology, 22, formats,
                38, signature, 39, signature,
            ],
        );
        let objects = |i: u64| table + 2 * w as u64 * i;
        let vertex_parts = ptrs(&mut h, &[objects(6), objects(5), objects(8)]);
        let pixel_parts = ptrs(&mut h, &[objects(7), objects(9)]);
        for (i, key, stage, sub, n) in [
            (0, pre, vs, vertex_parts, 3),
            (1, shade, ps, pixel_parts, 2),
        ] {
            let exports = ptrs(&mut h, &[stage]);
            let program = ptrs(&mut h, &[key, 1, exports, n, sub, i + 1]);
            patch(&mut h, objects(i) + w as u64, program);
        }
        let desc = descriptor(&mut h, 0, 10, table);
        let entries = p.entries.len();
        for bad in [objects(6) + 1, objects(0), objects(10), objects(5)] {
            patch(&mut h, vertex_parts, bad);
            assert_eq!(call!(d, 62, &[desc, si, out]), Err(Error::INVALID_ARGUMENT));
            assert_eq!(p.entries.len(), entries);
            assert_eq!(memory::pointer(&h, out).unwrap(), root);
        }
        patch(&mut h, vertex_parts, objects(6));
        patch(&mut h, signature, 0);
        assert_eq!(call!(d, 62, &[desc, si, out]), Err(POINTER));
        patch(&mut h, signature, semantic);
        let library = create!(d, 62, &[desc, si, out]);
        h.memory[start..].fill(0xdd);
        let src = ptrs(&mut h, &[library, 0, 0]);
        let refs = ptrs(&mut h, &[pre, shade]);
        let generic = ptrs(&mut h, &[final_name, 2, refs, 0, 0]);
        let table = ptrs(&mut h, &[29, generic, 6, src]);
        let desc = descriptor(&mut h, 4, 2, table);
        patch(&mut h, refs, shade);
        assert_eq!(call!(d, 62, &[desc, si, out]), Err(Error::INVALID_ARGUMENT));
        patch(&mut h, refs, pre);
        let state = create!(d, 62, &[desc, si, out]);
        call!(library, 2, &[]).unwrap();
        let properties = create!(state, 0, &[pi, out]);
        assert_eq!(
            h.interface(properties).unwrap().id,
            h.interface(state).unwrap().id
        );
        assert_eq!(create!(properties, 8, &[final_name, ri, out]), root);
        assert_eq!(create!(properties, 9, &[vs, ri, out]), root);
        assert_eq!(
            call!(properties, 8, &[final_name, si, out]),
            Err(NO_INTERFACE)
        );
        let set = words(&mut h, &[1, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        let id = set + 8;
        assert_eq!(call!(properties, 7, &[id, pre]), Ok(id));
        assert_eq!(memory::read::<32>(&h, id).unwrap(), [0; 32]);
        assert_eq!(call!(properties, 7, &[id, final_name]), Ok(id));
        assert_ne!(memory::read::<32>(&h, id).unwrap(), [0; 32]);
        let allocator = create!(d, 9, &[0, ai, out]);
        let list = create!(d, 12, &[0, 0, allocator, 0, li, out]);
        call!(list, 84, &[set]).unwrap();
        call!(properties, 2, &[]).unwrap();
        call!(state, 2, &[]).unwrap();
        call!(list, 9, &[]).unwrap();
        let stale = create!(d, 12, &[0, 0, allocator, 0, li, out]);
        call!(stale, 84, &[set]).unwrap();
        assert_eq!(call!(stale, 9, &[]), Err(Error::INVALID_ARGUMENT));
    }
}

#[test]
fn every_stage_requires_a_compatible_root_before_publication() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut h = Guest::new(width);
        let mut p = Process::new(factory());
        let out = h.base + 64;
        p.bind_d3d12_device(&mut h, &Backend, 0, out).unwrap();
        let d = memory::pointer(&h, out).unwrap();
        let iid = data(&mut h, &Interface::StateObject12.iid());
        let vertex = name(&mut h, "triangle");
        let pixel = name(&mut h, "pixel");
        let draw = name(&mut h, "render");
        let ms = library(
            &mut h,
            vertex,
            include_bytes!("../../../tests/support/dxil/triangle.ms.dxil"),
        );
        let ps = library(
            &mut h,
            pixel,
            include_bytes!("../../../tests/support/dxil/tint.ps.dxil"),
        );
        let mut root = |version, flags| {
            let serialized = crate::shaders::dxbc::root_container(
                &[version, 0u32, 0, 0, 0, flags]
                    .into_iter()
                    .flat_map(u32::to_le_bytes)
                    .collect::<Vec<_>>(),
            )
            .unwrap();
            let code = data(&mut h, &serialized);
            ptrs(&mut h, &[code, serialized.len() as u64])
        };
        let r1 = root(1, 0);
        let r2 = root(2, 0);
        let incompatible = root(2, 1);
        let formats = words(&mut h, &[28, 0, 0, 0, 0, 0, 0, 0, 1]);
        let table = ptrs(
            &mut h,
            &[
                31,
                r1,
                31,
                incompatible,
                5,
                ms,
                5,
                ps,
                7,
                0,
                7,
                0,
                22,
                formats,
                29,
                0,
            ],
        );
        let w = memory::pointer_bytes(&h) as u64;
        let sub = |i: u64| table + 2 * w * i;
        for (index, shader) in [(0, vertex), (1, pixel)] {
            let alias = ptrs(&mut h, &[shader]);
            let a = ptrs(&mut h, &[sub(index), 1, alias]);
            patch(&mut h, sub(index + 4) + w, a);
        }
        let exports = ptrs(&mut h, &[vertex, pixel]);
        let field = ptrs(&mut h, &[sub(6)]);
        let program = ptrs(&mut h, &[draw, 2, exports, 1, field]);
        patch(&mut h, sub(7) + w, program);
        let descriptor = descriptor(&mut h, 4, 8, table);
        let count = h.interfaces.len();
        assert_eq!(
            ready(p.invoke(&mut h, &mut Backend, d, 62, &[descriptor, iid, out])),
            Err(Error::INVALID_ARGUMENT)
        );
        assert_eq!(h.interfaces.len(), count);
        patch(&mut h, sub(1) + w, r2);
        ready(p.invoke(&mut h, &mut Backend, d, 62, &[descriptor, iid, out])).unwrap();
        for kind in [42, 43] {
            patch(&mut h, sub(0), kind);
            assert_eq!(
                ready(p.invoke(&mut h, &mut Backend, d, 62, &[descriptor, iid, out])),
                Err(Error::UNSUPPORTED)
            );
            assert_eq!(h.interfaces.len(), count + 1);
        }
    }
}
