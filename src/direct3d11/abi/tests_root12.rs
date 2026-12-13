use super::*;

fn invoke_export(p: &mut Process, h: &mut Guest, export: Export, args: &[u64]) -> ReturnValue {
    let f = frame(h, 800, args, None);
    let completion = ready(p.invoke_export(h, &mut Backend, export, f)).unwrap();
    if h.width == PointerWidth::Bits32 {
        assert_eq!(completion.x86_stack_argument_bytes, args.len() as u32 * 4);
    }
    completion.value
}

#[test]
fn root_exports_own_blobs_and_stable_v10_and_v11_projections() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        for versioned in [false, true] {
            let mut h = Guest::new(width);
            h.memory.resize(4096, 0);
            let p = memory::pointer_bytes(&h);
            let mut process = Process::new(factory());
            let base = h.base;
            let out = base + 8;
            let error = base + 16;
            let input = base + 64;
            let desc = 64 + if versioned { p } else { 0 };
            let parameters = 160;
            let visibility = if p == 4 { 16 } else { 24 };
            let ranges = 240;
            if versioned {
                h.store(64, &2u32.to_le_bytes());
            }
            h.store(desc, &1u32.to_le_bytes());
            h.store(desc + p, &(base + parameters as u64).to_le_bytes()[..p]);
            h.store(parameters + p, &1u32.to_le_bytes());
            h.store(
                parameters + 2 * p,
                &(base + ranges as u64).to_le_bytes()[..p],
            );
            h.store(parameters + visibility, &5u32.to_le_bytes());
            let mut table = vec![0u32, 4, 12, 3];
            if versioned {
                table.push(4);
            }
            table.push(17);
            h.store(
                ranges,
                &table
                    .into_iter()
                    .flat_map(u32::to_le_bytes)
                    .collect::<Vec<_>>(),
            );
            h.store(16, &[255; 8]);
            let status = if versioned {
                invoke_export(
                    &mut process,
                    &mut h,
                    Export::D3D12SerializeVersionedRootSignature,
                    &[input, out, error],
                )
            } else {
                invoke_export(
                    &mut process,
                    &mut h,
                    Export::D3D12SerializeRootSignature,
                    &[input, 1, out, error],
                )
            };
            assert_eq!(status, ReturnValue::HResult(0));
            assert_eq!(memory::pointer(&h, error).unwrap(), 0);
            macro_rules! call {
                ($o:expr,$s:expr,$a:expr) => {
                    ready(process.invoke(&mut h, &mut Backend, $o, $s, $a)).unwrap()
                };
            }
            let blob = memory::pointer(&h, out).unwrap();
            let first = call!(blob, 3, &[]);
            let len = call!(blob, 4, &[]);
            let bytes = memory::read_vec(&h, first, len as usize).unwrap();
            assert_eq!(&bytes[..4], b"DXBC");
            assert_ne!(&bytes[4..20], &[0; 16]);
            assert_eq!(call!(blob, 2, &[]), 0);
            assert!(!h.mapped);
            let serialized = h.store(384, &bytes);

            let iid = h.store(40, &Interface::VersionedRootDeserializer12.iid());
            assert_eq!(
                invoke_export(
                    &mut process,
                    &mut h,
                    Export::D3D12CreateVersionedRootSignatureDeserializer,
                    &[serialized, len, iid, out]
                ),
                ReturnValue::HResult(0)
            );
            let object = memory::pointer(&h, out).unwrap();
            let original = call!(object, 4, &[]);
            let u32_at = |h: &Guest, at| u32::from_le_bytes(memory::read(h, at).unwrap());
            for version in [1u32, 2, 1] {
                assert_eq!(call!(object, 3, &[u64::from(version), error]), 0);
                let image = memory::pointer(&h, error).unwrap();
                assert_eq!(u32_at(&h, image), version);
                assert_eq!(image == original, version == if versioned { 2 } else { 1 });
                let table = memory::pointer(&h, image + 2 * p as u64).unwrap();
                assert_eq!(u32_at(&h, table + visibility as u64), 5);
                let range = memory::pointer(&h, table + 2 * p as u64).unwrap();
                assert_eq!(u32_at(&h, range + 8), 12);
                assert_eq!(u32_at(&h, range + 12), 3);
                if version == 2 {
                    assert_eq!(u32_at(&h, range + 16), if versioned { 4 } else { 3 });
                }
                assert_eq!(u32_at(&h, range + if version == 1 { 16 } else { 20 }), 17);
                assert_eq!(call!(object, 4, &[]), original);
            }
            assert_eq!(call!(object, 2, &[]), 0);
            assert!(!h.mapped);

            let iid = h.store(40, &Interface::RootDeserializer12.iid());
            assert_eq!(
                invoke_export(
                    &mut process,
                    &mut h,
                    Export::D3D12CreateRootSignatureDeserializer,
                    &[serialized, len, iid, out]
                ),
                ReturnValue::HResult(0)
            );
            let object = memory::pointer(&h, out).unwrap();
            let table_desc = call!(object, 3, &[]);
            assert_eq!(u32_at(&h, table_desc), 1);
            assert_eq!(call!(object, 2, &[]), 0);
            assert!(!h.mapped);

            let status = invoke_export(
                &mut process,
                &mut h,
                Export::D3D12SerializeRootSignature,
                &[input, 99, out, error],
            );
            assert_eq!(status, ReturnValue::HResult(Error::INVALID_ARGUMENT.0));
            assert_eq!(memory::pointer(&h, out).unwrap(), 0);
            let diagnostic = memory::pointer(&h, error).unwrap();
            assert!(call!(diagnostic, 4, &[]) > 1);
            assert_eq!(call!(diagnostic, 2, &[]), 0);
            assert!(!h.mapped);
        }
    }
}
