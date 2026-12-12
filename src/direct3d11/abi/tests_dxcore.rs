use super::*;
use crate::dxcore::{D3D11_GRAPHICS, GPU};

fn entry(luid: u64) -> dxgi::AdapterSnapshot {
    let mut meta = dxgi::AdapterMetadata::default();
    meta.supports_d3d11_graphics = true;
    dxgi::AdapterSnapshot::new(dxgi::AdapterDesc::new(luid), vec![]).with_metadata(meta)
}

fn method(process: &mut Process, host: &mut Guest, slot: u32, words: &[u64]) -> ReturnValue {
    let frame = frame(host, 800, words, None);
    let completion = ready(process.invoke_frame(host, &mut Backend, slot, frame)).unwrap();
    if !matches!(completion.value, ReturnValue::NonContinuableException(_)) {
        let bytes = if host.width == PointerWidth::Bits32 {
            words.len() as u32 * 4
        } else {
            0
        };
        assert_eq!(completion.x86_stack_argument_bytes, bytes);
    }
    completion.value
}

fn create(process: &mut Process, host: &mut Guest) -> u64 {
    let iid = host.store(0, &Interface::DxCoreFactory.iid());
    let out = host.base + 64;
    let export = frame(host, 800, &[iid, out], None);
    let result = ready(process.invoke_export(
        host,
        &mut Backend,
        Export::DxCoreCreateAdapterFactory,
        export,
    ))
    .unwrap();
    assert_eq!(result.value, ReturnValue::HResult(0));
    memory::pointer(host, out).unwrap()
}

#[test]
fn dxcore_export_preserves_session_identity_and_windows_layouts_on_both_widths() {
    use ReturnValue::{HResult, Unsigned};
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut guest = Guest::new(width);
        let registry = dxgi::AdapterRegistry::new(vec![entry(23)]).unwrap();
        let mut process = Process::new(registry.create_factory());
        let factory = create(&mut process, &mut guest);
        let factory_iid = guest.store(0, &Interface::DxCoreFactory1.iid());
        let adapter_iid = guest.store(16, &Interface::DxCoreAdapter.iid());
        let list_iid = guest.store(32, &Interface::DxCoreList.iid());
        let luid = guest.store(48, &23u64.to_le_bytes());
        let out = guest.base + 64;
        let attributes = guest.store(80, &D3D11_GRAPHICS);
        guest.store(96, &GPU);
        assert_eq!(
            method(
                &mut process,
                &mut guest,
                3,
                &[factory, 2, attributes, list_iid, out]
            ),
            HResult(0)
        );
        let list = memory::pointer(&guest, out).unwrap();
        assert_eq!(method(&mut process, &mut guest, 4, &[list]), Unsigned(1));
        assert_eq!(
            method(&mut process, &mut guest, 3, &[list, 0, adapter_iid, out]),
            HResult(0)
        );
        let adapter = memory::pointer(&guest, out).unwrap();
        assert_eq!(
            method(
                &mut process,
                &mut guest,
                4,
                &[factory, luid, adapter_iid, out]
            ),
            HResult(0)
        );
        assert_eq!(memory::pointer(&guest, out).unwrap(), adapter);
        assert_eq!(method(&mut process, &mut guest, 2, &[factory]), Unsigned(0));
        assert_eq!(
            method(&mut process, &mut guest, 12, &[adapter, factory_iid, out]),
            HResult(0)
        );
        assert_eq!(memory::pointer(&guest, out).unwrap(), factory);
        guest.store(64, &[0xcd; 16]);
        assert_eq!(
            method(&mut process, &mut guest, 7, &[adapter, 0, out]),
            HResult(0)
        );
        assert_eq!(memory::pointer(&guest, out).unwrap(), 8);
        assert_eq!(guest.memory[64 + memory::pointer_bytes(&guest)], 0xcd);
        assert_eq!(
            method(&mut process, &mut guest, 6, &[adapter, 0, 7, out]),
            HResult(Error::INVALID_ARGUMENT.0)
        );
        assert_eq!(memory::pointer(&guest, out).unwrap(), 8);
        assert_eq!(
            method(&mut process, &mut guest, 13, &[adapter, 0, 0, 0, 16, out]),
            HResult(0)
        );
        assert_eq!(&guest.memory[64..80], &23u128.to_le_bytes());
        let details = guest.store(160, &[0; 8]);
        let input = guest.store(168, &42u64.to_le_bytes());
        assert_eq!(
            method(
                &mut process,
                &mut guest,
                11,
                &[adapter, 1, 8, details, 8, input]
            ),
            HResult(0)
        );
        assert_eq!(
            method(
                &mut process,
                &mut guest,
                9,
                &[adapter, 1, 8, details, 36, out]
            ),
            HResult(0)
        );
        assert_eq!(&guest.memory[88..96], &42u64.to_le_bytes());
        assert_eq!(&guest.memory[96..100], &[0; 4]);
        assert_eq!(
            method(&mut process, &mut guest, 4, &[factory, luid, list_iid, out]),
            HResult(NO_INTERFACE.0)
        );
        assert_eq!(memory::pointer(&guest, out).unwrap(), 0);
        registry.publish(vec![entry(24)]).unwrap();
        assert_eq!(method(&mut process, &mut guest, 5, &[list]), Unsigned(1));
        assert_eq!(
            method(
                &mut process,
                &mut guest,
                4,
                &[factory, luid, adapter_iid, out]
            ),
            HResult(Error::DEVICE_REMOVED.0)
        );
        assert_eq!(
            method(&mut process, &mut guest, 6, &[adapter, 0, 8, out]),
            HResult(0)
        );
        assert_eq!(&guest.memory[64..72], &23u64.to_le_bytes());
    }
}
