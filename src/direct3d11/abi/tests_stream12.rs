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
        let stride = if matches!(tag, 0..=6 | 12 | 19 | 24 | 25) {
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
