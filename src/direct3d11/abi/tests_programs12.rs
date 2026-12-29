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
    let store = Rc::new(Origin::default());
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut h = Guest::new(width);
        h.shader_cache = Some(store.clone());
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
        // Rebuild precisely the same mesh program through the PSO stream API.
        let shader = include_bytes!("../../../tests/support/dxil/triangle.ms.dxil");
        let pixel = include_bytes!("../../../tests/support/dxil/tint.ps.dxil");
        let root = memory::pointer(&h, r1).unwrap();
        let ms = data(&mut h, shader);
        let ps = data(&mut h, pixel);
        let mut stream = Vec::new();
        for (tag, ptr, len) in [
            (29u32, root, 68),
            (25, ms, shader.len() as u64),
            (2, ps, pixel.len() as u64),
        ] {
            stream.extend(tag.to_le_bytes());
            stream.resize(stream.len().next_multiple_of(w as usize), 0xff);
            for value in [ptr, len] {
                stream.extend(&value.to_le_bytes()[..w as usize]);
            }
        }
        stream.extend(
            [15u32, 28, 0, 0, 0, 0, 0, 0, 0, 1]
                .into_iter()
                .flat_map(u32::to_le_bytes),
        );
        let src = data(&mut h, &stream);
        let stream = ptrs(&mut h, &[stream.len() as u64, src]);
        let pso_iid = data(&mut h, &Interface::PipelineState12.iid());
        ready(p.invoke(&mut h, &mut Backend, d, 47, &[stream, pso_iid, out])).unwrap();
        assert_eq!(store.writes.get(), 1);
        let count = h.interfaces.len();
        for kind in [42, 43] {
            patch(&mut h, sub(0), kind);
            assert_eq!(
                ready(p.invoke(&mut h, &mut Backend, d, 62, &[descriptor, iid, out])),
                Err(Error::UNSUPPORTED)
            );
            assert_eq!(h.interfaces.len(), count);
        }
    }
}

use std::cell::Cell;

#[derive(Default)]
struct Origin {
    backend: Cell<u8>,
    reads: Cell<usize>,
    writes: Cell<usize>,
    abort: Cell<bool>,
    records: RefCell<HashMap<u64, Vec<u8>>>,
}

impl ShaderCache for Origin {
    fn backend(&self) -> [u8; 16] {
        [self.backend.get(); 16]
    }
    fn read(&self, key: u64, size: usize) -> Result<Option<Vec<u8>>> {
        self.reads.set(self.reads.get() + 1);
        Ok(self
            .records
            .borrow()
            .get(&key)
            .filter(|b| b.len() == size)
            .cloned())
    }
    fn commit(&self, records: &[ShaderCacheRecord]) -> Result<()> {
        let mut next = self.records.borrow().clone();
        for record in records {
            next.insert(record.key(), record.bytes().to_vec());
            if self.abort.get() {
                return Err(Error::OUT_OF_MEMORY);
            }
        }
        self.writes.set(self.writes.get() + 1);
        self.records.replace(next);
        Ok(())
    }
}

fn compute(h: &mut Guest, p: &mut Process, version: u32, flags: u32) -> (u64, u64, u64, u64) {
    h.memory.resize(4096, 0);
    let out = h.base + 64;
    p.bind_d3d12_device(h, &Backend, 0, out).unwrap();
    let device = memory::pointer(h, out).unwrap();
    let root_iid = data(h, &Interface::RootSignature12_1.iid());
    let pso_iid = data(h, &Interface::PipelineState12_1.iid());
    let mut root = vec![version, 1, 24, 0, 0, flags, 4, 0, 36, 0, 0];
    if version == 2 {
        root.push(2);
    }
    let blob = crate::shaders::dxbc::root_container(
        &root
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect::<Vec<_>>(),
    )
    .unwrap();
    let source = data(h, &blob);
    ready(p.invoke(
        h,
        &mut Backend,
        device,
        16,
        &[0, source, blob.len() as u64, root_iid, out],
    ))
    .unwrap();
    let root = memory::pointer(h, out).unwrap();
    let shader = crate::test_dxbc::compute_fill_shader();
    let code = data(h, &shader);
    let desc = ptrs(h, &[root, code, shader.len() as u64, 0, 0, 0, 0]);
    (device, desc, pso_iid, out)
}

#[test]
fn cached_blob_rechecks_source_and_backend_before_publication() {
    let store = Rc::new(Origin::default());
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut h = Guest::new(width);
        h.shader_cache = Some(store.clone());
        let mut p = Process::new(factory());
        let w = memory::pointer_bytes(&h) as u64;
        let (d, desc, iid, out) = compute(&mut h, &mut p, 1, 0);
        macro_rules! build {
            () => {
                ready(p.invoke(&mut h, &mut Backend, d, 11, &[desc, iid, out]))
            };
        }
        build!().unwrap();
        let pso = memory::pointer(&h, out).unwrap();
        ready(p.invoke(&mut h, &mut Backend, pso, 8, &[out])).unwrap();
        let blob = memory::pointer(&h, out).unwrap();
        let ptr = ready(p.invoke(&mut h, &mut Backend, blob, 3, &[])).unwrap();
        let len = ready(p.invoke(&mut h, &mut Backend, blob, 4, &[])).unwrap();
        patch(&mut h, desc + 4 * w, ptr);
        patch(&mut h, desc + 5 * w, len);
        build!().unwrap();
        // With and without cached data these are identical live keys.
        assert_eq!(p.pipeline_compilations(), 1);
        assert_ne!(memory::pointer(&h, out).unwrap(), pso);
        let count = h.interfaces.len();
        for (offset, error) in [
            (7, Error(0x887e0002)),
            (8, Error(0x887e0001)),
            (16, Error(0x887e0002)),
            (32, Error(0x887e0002)), // creating SDK
            (len - 1, Error::INVALID_ARGUMENT),
        ] {
            let index = (ptr - h.base + offset) as usize;
            h.memory[index] ^= 1;
            assert_eq!(build!(), Err(error));
            h.memory[index] ^= 1;
        }
        patch(&mut h, desc + w, 0);
        assert_eq!(build!(), Err(POINTER));
        assert_eq!(count, h.interfaces.len());
        assert_eq!(p.pipeline_compilations(), 1);
        ready(p.invoke(&mut h, &mut Backend, blob, 2, &[])).unwrap();
        assert!(!h.mapped);
        assert_eq!(store.writes.get(), 1);
    }
}

#[test]
fn origin_transactions_reopen_validate_and_roll_back_interrupted_writes() {
    let store = Rc::new(Origin::default());
    let open = |width| {
        let mut h = Guest::new(width);
        h.shader_cache = Some(store.clone());
        let p = Process::new(factory());
        (h, p)
    };
    let build = |h: &mut Guest, p: &mut Process, version, flags| {
        let (d, desc, iid, out) = compute(h, p, version, flags);
        ready(p.invoke(h, &mut Backend, d, 11, &[desc, iid, out])).unwrap();
        memory::pointer(h, out).unwrap()
    };
    let (mut h, mut p) = open(PointerWidth::Bits32);
    p.begin_shader_cache_transaction(&h).unwrap();
    assert_eq!(
        p.begin_shader_cache_transaction(&h),
        Err(Error::INVALID_CALL)
    );
    build(&mut h, &mut p, 1, 0);
    build(&mut h, &mut p, 1, 1);
    assert!(store.records.borrow().is_empty());
    p.rollback_shader_cache_transaction().unwrap();
    assert!(store.records.borrow().is_empty());
    p.begin_shader_cache_transaction(&h).unwrap();
    build(&mut h, &mut p, 1, 0);
    build(&mut h, &mut p, 1, 1);
    p.commit_shader_cache_transaction(&h).unwrap();
    assert_eq!(store.records.borrow().len(), 2);
    assert_eq!(store.writes.get(), 1);
    p.retire(&mut h);
    let (mut h, mut p) = open(PointerWidth::Bits64);
    // Different pointer sizes, root object addresses and RTS0 revisions.
    let reads = store.reads.get();
    build(&mut h, &mut p, 2, 0);
    build(&mut h, &mut p, 2, 1);
    assert_eq!(store.reads.get(), reads + 2);
    assert_eq!(store.writes.get(), 1);
    let good = store.records.borrow().clone();
    let mut records = store.records.borrow_mut();
    let mut values = records.values_mut();
    values.next().unwrap()[7] ^= 1;
    values.next().unwrap().truncate(32);
    drop(records);
    let before = store.records.borrow().clone();
    p.begin_shader_cache_transaction(&h).unwrap();
    build(&mut h, &mut p, 2, 0);
    build(&mut h, &mut p, 2, 1);
    store.backend.set(1);
    assert_eq!(
        p.commit_shader_cache_transaction(&h),
        Err(Error(0x887e0002))
    );
    store.backend.set(0);
    store.abort.set(true);
    assert_eq!(
        p.commit_shader_cache_transaction(&h),
        Err(Error::OUT_OF_MEMORY)
    );
    assert_eq!(*store.records.borrow(), before);
    store.abort.set(false);
    p.commit_shader_cache_transaction(&h).unwrap();
    assert_eq!(*store.records.borrow(), good);
    assert_eq!(store.writes.get(), 2);
    store.backend.set(1);
    build(&mut h, &mut p, 1, 0);
    assert_eq!(store.records.borrow().len(), 3);
    assert_eq!(store.writes.get(), 3);
}

#[test]
fn state_object_library_aliases_select_body_stage_and_root_before_publication() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut h = Guest::new(width);
        let w = memory::pointer_bytes(&h);
        let mut p = Process::new(factory());
        let out = h.base + 64;
        p.bind_d3d12_device(&mut h, &Backend, 0, out).unwrap();
        let d = memory::pointer(&h, out).unwrap();
        let iid = data(&mut h, &Interface::StateObject12.iid());
        let mut root = |words: &[u32]| {
            let bytes = crate::shaders::dxbc::root_container(
                &words
                    .iter()
                    .flat_map(|v| v.to_le_bytes())
                    .collect::<Vec<_>>(),
            )
            .unwrap();
            let code = data(&mut h, &bytes);
            ptrs(&mut h, &[code, bytes.len() as u64])
        };
        let empty = root(&[1, 0, 0, 0, 0, 1]);
        let visible = |visibility| [1, 1, 24, 0, 0, 1, 1, visibility, 36, 1, 0, 4];
        let pixel_root = root(&visible(5));
        let vertex_root = root(&visible(1));
        let position = name(&mut h, "position");
        let red = name(&mut h, "red");
        let vs = name(&mut h, "vertex");
        let ps = name(&mut h, "pixel");
        let green = name(&mut h, "green");
        let tinted = name(&mut h, "tinted");
        let wildcard = name(&mut h, "*");
        let missing = name(&mut h, "Red");
        let draw = name(&mut h, "draw");
        let material = include_bytes!("../../../tests/support/dxil/material.lib.dxil");
        let code = data(&mut h, material);
        let names = ptrs(&mut h, &[vs, position, 0, ps, red, 0]);
        let lib = ptrs(&mut h, &[code, material.len() as u64, 2, names]);
        let semantic = data(&mut h, b"POSITION\0");
        let mut element = semantic.to_le_bytes()[..w].to_vec();
        element.extend([0, 2u32, 0, 0, 0, 0].into_iter().flat_map(u32::to_le_bytes));
        let element = data(&mut h, &element);
        let layout = ptrs(&mut h, &[element, 1]);
        let formats = words(&mut h, &[28, 0, 0, 0, 0, 0, 0, 0, 1]);
        let base = ptrs(&mut h, &[31, empty, 5, lib, 19, layout, 22, formats, 29, 0]);
        let w = w as u64;
        let fields = ptrs(&mut h, &[base + 4 * w, base + 6 * w]);
        let refs = ptrs(&mut h, &[ps, vs]);
        let def = ptrs(&mut h, &[draw, 2, refs, 2, fields]);
        patch(&mut h, base + 9 * w, def);
        let desc = descriptor(&mut h, 4, 5, base);
        macro_rules! create {
            () => {
                ready(p.invoke(&mut h, &mut Backend, d, 62, &[desc, iid, out]))
            };
        }
        // An unused tinted() must not make b1 mandatory on either red or green.
        create!().unwrap();
        patch(&mut h, names + 4 * w, green);
        create!().unwrap();
        let entries = p.entries.len();
        let old = memory::pointer(&h, out).unwrap();
        for (offset, bad) in [
            (4, missing),
            (4, wildcard),
            (4, position),
            (4, tinted),
            (3, vs),
        ] {
            patch(&mut h, names + offset * w, bad);
            assert_eq!(
                create!(),
                Err(Error::INVALID_ARGUMENT),
                "failure {offset} {bad}"
            );
            patch(
                &mut h,
                names + offset * w,
                if offset == 4 { green } else { ps },
            );
            assert_eq!(p.entries.len(), entries);
            assert_eq!(memory::pointer(&h, out).unwrap(), old);
        }
        patch(&mut h, names + 4 * w, tinted);
        patch(&mut h, base + w, vertex_root);
        assert_eq!(create!(), Err(Error::INVALID_ARGUMENT));
        patch(&mut h, base + w, pixel_root);
        create!().unwrap();
        // No aliases exposes all entries by original name. Generic program
        // references must not silently keep the aliases from the prior call.
        patch(&mut h, lib + 2 * w, 0);
        assert_eq!(create!(), Err(Error::INVALID_ARGUMENT));
        patch(&mut h, refs, tinted);
        patch(&mut h, refs + w, position);
        create!().unwrap();
        patch(&mut h, refs + w, green);
        assert_eq!(create!(), Err(Error::INVALID_ARGUMENT));
    }
}

#[test]
fn state_object_library_links_mesh_payload_and_patch_stages_atomically() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let store = Rc::new(Origin::default());
        let mut h = Guest::new(width);
        h.shader_cache = Some(store.clone());
        let mut p = Process::new(factory());
        let out = h.base + 64;
        p.bind_d3d12_device(&mut h, &Backend, 0, out).unwrap();
        let d = memory::pointer(&h, out).unwrap();
        let iid = data(&mut h, &Interface::StateObject12.iid());
        let w = memory::pointer_bytes(&h) as u64;
        let mut root = |words: &[u32]| {
            let bytes = crate::shaders::dxbc::root_container(
                &words
                    .iter()
                    .flat_map(|v| v.to_le_bytes())
                    .collect::<Vec<_>>(),
            )
            .unwrap();
            let code = data(&mut h, &bytes);
            ptrs(&mut h, &[code, bytes.len() as u64])
        };
        let empty = root(&[1, 0, 0, 0, 0, 0]);
        let srv = root(&[1, 1, 24, 0, 0, 0, 3, 0, 36, 5, 2]);
        let ia = root(&[1, 0, 0, 0, 0, 1]);
        let mut library = |bytes: &[u8]| {
            let code = data(&mut h, bytes);
            ptrs(&mut h, &[code, bytes.len() as u64, 0, 0])
        };
        let mesh = library(include_bytes!("../../../tests/support/dxil/mesh.lib.dxil"));
        let tess = library(include_bytes!(
            "../../../tests/support/dxil/tessellation.lib.dxil"
        ));
        let [
            draw,
            simple,
            alternate,
            build,
            launch,
            color,
            vertex,
            hull,
            domain,
        ] = [
            "draw",
            "simple",
            "alternate",
            "build",
            "launch",
            "color",
            "passthrough",
            "controls",
            "evaluate",
        ]
        .map(|s| name(&mut h, s));
        let formats = words(&mut h, &[28, 0, 0, 0, 0, 0, 0, 0, 1]);
        let topology = words(&mut h, &[4]);
        let semantic = data(&mut h, b"POSITION\0");
        let mut element = semantic.to_le_bytes()[..w as usize].to_vec();
        element.extend([0, 2u32, 0, 0, 0, 0].into_iter().flat_map(u32::to_le_bytes));
        let element = data(&mut h, &element);
        let layout = ptrs(&mut h, &[element, 1]);
        let base = ptrs(
            &mut h,
            &[
                31, empty, 5, mesh, 22, formats, 29, 0, 19, layout, 21, topology,
            ],
        );
        let fields = ptrs(&mut h, &[base + 4 * w, base + 8 * w, base + 10 * w]);
        let refs = ptrs(&mut h, &[simple, color, launch, domain]);
        let def = ptrs(&mut h, &[draw, 2, refs, 1, fields]);
        patch(&mut h, base + 7 * w, def);
        let mesh_desc = descriptor(&mut h, 4, 4, base);
        let tess_desc = descriptor(&mut h, 4, 6, base);
        macro_rules! create {
            ($desc:expr) => {
                ready(p.invoke(&mut h, &mut Backend, d, 62, &[$desc, iid, out]))
            };
        }
        macro_rules! reject {
            ($desc:expr) => {{
                let old = (
                    memory::pointer(&h, out).unwrap(),
                    p.entries.len(),
                    store.writes.get(),
                );
                assert_eq!(create!($desc), Err(Error::INVALID_ARGUMENT));
                assert_eq!(
                    (
                        memory::pointer(&h, out).unwrap(),
                        p.entries.len(),
                        store.writes.get()
                    ),
                    old
                );
            }};
        }
        for (entry, writes) in [(simple, 1), (alternate, 2), (simple, 2)] {
            patch(&mut h, refs, entry);
            create!(mesh_desc).unwrap();
            assert_eq!(store.writes.get(), writes);
        }
        patch(&mut h, def + w, 3);
        reject!(mesh_desc); // simple has no payload
        patch(&mut h, refs, build);
        reject!(mesh_desc); // t5, space2 is missing
        patch(&mut h, base + w, srv);
        create!(mesh_desc).unwrap();
        assert_eq!(store.writes.get(), 3);
        patch(&mut h, def + w, 2);
        reject!(mesh_desc); // build requires launch
        patch(&mut h, base + w, ia);
        patch(&mut h, base + 3 * w, tess);
        patch(&mut h, refs, vertex);
        patch(&mut h, refs + 2 * w, hull);
        patch(&mut h, def + 3 * w, 3);
        patch(&mut h, def + w, 3);
        reject!(tess_desc); // hull without domain
        patch(&mut h, def + w, 4);
        create!(tess_desc).unwrap();
        assert_eq!(store.writes.get(), 4);
    }
}

#[test]
fn public_12_1_device_rejects_dxr_work_graphs_and_vrs_before_publishing_work() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut h = Guest::new(width);
        let mut p = Process::new(factory());
        let mut gpu = super::features12::qualified_renderer();
        let out = h.base + 64;
        let iid = data(&mut h, &Interface::Device12_8.iid());
        let create = frame(&mut h, 800, &[0, 0xc100, iid, out], None);
        let result =
            ready(p.invoke_export(&mut h, &mut gpu, Export::D3D12CreateDevice, create)).unwrap();
        assert_eq!(result.value, ReturnValue::HResult(0));
        let device = memory::pointer(&h, out).unwrap();
        macro_rules! call {
            ($o:expr,$s:expr,$a:expr) => {
                ready(p.invoke(&mut h, &mut gpu, $o, $s, $a))
            };
        }
        for (option, size, absent) in [(27, 12, 8), (30, 20, 8), (53, 16, 0)] {
            let buffer = h.store(112, &[0xcd; 24]);
            assert_eq!(
                call!(device, 13, &[option, buffer, size - 1]),
                Err(Error::INVALID_ARGUMENT)
            );
            assert_eq!(&h.memory[112..136], &[0xcd; 24]);
            call!(device, 13, &[option, buffer, size]).unwrap();
            assert_eq!(memory::at_u32(&h.memory, 112 + absent), 0);
        }
        let state = data(&mut h, &Interface::StateObject12.iid());
        let s = h.store(180, &[0xcd; 8]);
        let export = name(&mut h, "entry");
        for bytes in [
            include_bytes!("../../../tests/support/dxil/unsupported_vrs.ps.dxil").as_slice(),
            include_bytes!("../../../tests/support/dxil/unsupported_graph.lib.dxil").as_slice(),
            include_bytes!("../../../tests/support/dxil/unsupported_ray.lib.dxil").as_slice(),
        ] {
            let lib = library(&mut h, export, bytes);
            let base = ptrs(&mut h, &[5, lib]);
            let desc = descriptor(&mut h, 0, 1, base);
            assert!(matches!(
                call!(device, 62, &[desc, state, s]),
                Err(Error::UNSUPPORTED | Error::INVALID_ARGUMENT)
            ));
            assert_eq!(&h.memory[180..188], &[0xcd; 8]);
        }
        for (kind, tag) in [(3, 9), (4, 13)] {
            let payload = words(&mut h, &[1, 0, 0, 0]);
            let base = ptrs(&mut h, &[tag, payload]);
            let desc = descriptor(&mut h, kind, 1, base);
            assert_eq!(
                call!(device, 62, &[desc, state, s]),
                Err(Error::UNSUPPORTED)
            );
        }
        let signature = data(&mut h, &Interface::CommandSignature12.iid());
        let dispatch_rays = words(&mut h, &[9, 0, 0, 0]);
        let desc = descriptor(&mut h, 104, 1, dispatch_rays);
        words(&mut h, &[0, 0]);
        assert_eq!(
            call!(device, 41, &[desc, 0, signature, s]),
            Err(Error::UNSUPPORTED)
        );
        assert_eq!(&h.memory[180..188], &[0xcd; 8]);
        let alloc_iid = data(&mut h, &Interface::CommandAllocator12.iid());
        let list_iid = data(&mut h, &Interface::GraphicsCommandList12_12.iid());
        call!(device, 9, &[0, alloc_iid, out]).unwrap();
        let allocator = memory::pointer(&h, out).unwrap();
        let graph = words(&mut h, &[3, 1, 0, 0]);
        for (slot, args) in [
            (72, vec![graph, 0, 0]),
            (76, vec![graph]),
            (77, vec![5, 0]),
            (78, vec![device]),
            (84, vec![graph]),
            (85, vec![graph]),
        ] {
            call!(device, 12, &[0, 0, allocator, 0, list_iid, out]).unwrap();
            let list = memory::pointer(&h, out).unwrap();
            assert_eq!(call!(list, slot, &args), Ok(0));
            assert_eq!(call!(list, 9, &[]), Err(Error::UNSUPPORTED), "slot {slot}");
        }
        call!(device, 12, &[0, 0, allocator, 0, list_iid, out]).unwrap();
        let fresh = memory::pointer(&h, out).unwrap();
        call!(fresh, 77, &[0, 0]).unwrap();
        call!(fresh, 78, &[0]).unwrap();
        assert_eq!(call!(fresh, 9, &[]), Ok(0));
        assert_eq!(call!(device, 37, &[]), Ok(0));
    }
}
