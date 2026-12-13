use super::*;
use crate::graphics::{Image, PixelFormat, modern::TextureSupport};

#[derive(Default)]
struct Gpu {
    colors: Vec<(u64, [f32; 4])>,
    depth: Vec<(Option<f32>, Option<u8>)>,
}
impl Renderer for Gpu {
    fn clear(&mut self, operation: Clear<'_>) -> std::result::Result<(), RenderError> {
        self.colors
            .push((operation.target.id(), operation.color.unwrap()));
        Ok(())
    }
    fn clear_depth_stencil(
        &mut self,
        _: &Image,
        depth: Option<f32>,
        stencil: Option<u8>,
    ) -> std::result::Result<(), RenderError> {
        self.depth.push((depth, stencil));
        Ok(())
    }
    fn draw(&mut self, _: Draw<'_>) -> std::result::Result<(), RenderError> {
        unreachable!()
    }
    fn modern_texture_support(&self, format: PixelFormat) -> TextureSupport {
        TextureSupport {
            texture_2d: true,
            render_target: !format.is_depth(),
            depth_stencil: format.is_depth(),
            sample_count_four: true,
            ..Default::default()
        }
    }
}

struct Fixture {
    host: Guest,
    process: Process,
    gpu: Gpu,
    device: u64,
    queue: u64,
    width: usize,
}
impl Fixture {
    fn new(width: PointerWidth) -> Self {
        let mut host = Guest::new(width);
        let mut process = Process::new(factory());
        let gpu = Gpu::default();
        let output = host.base + 64;
        process
            .bind_d3d12_device(&mut host, &gpu, 0, output)
            .unwrap();
        let device = memory::pointer(&host, output).unwrap();
        let width = memory::pointer_bytes(&host);
        let mut f = Self {
            host,
            process,
            gpu,
            device,
            queue: 0,
            width,
        };
        f.queue = f.make(Interface::CommandQueue12, 8, &[f.host.base + 128]);
        f
    }
    fn call(&mut self, obj: u64, slot: u32, args: &[u64]) -> Result<u64> {
        ready(
            self.process
                .invoke(&mut self.host, &mut self.gpu, obj, slot, args),
        )
    }
    fn make(&mut self, iid: Interface, slot: u32, args: &[u64]) -> u64 {
        let mut input = args.to_vec();
        let out = self.host.base + 64;
        input.extend([self.host.store(96, &iid.iid()), out]);
        self.call(self.device, slot, &input).unwrap();
        memory::pointer(&self.host, out).unwrap()
    }
    fn words(&mut self, start: usize, data: &[u32]) -> u64 {
        self.host.store(
            start,
            &data
                .iter()
                .flat_map(|v| v.to_le_bytes())
                .collect::<Vec<_>>(),
        )
    }
    fn ptr(&mut self, start: usize, value: u64) -> u64 {
        self.host.store(start, &value.to_le_bytes()[..self.width])
    }
    fn list(&mut self) -> u64 {
        let allocator = self.make(Interface::CommandAllocator12, 9, &[0]);
        self.make(
            Interface::GraphicsCommandList12_4,
            12,
            &[0, 0, allocator, 0],
        )
    }
    fn texture(&mut self, format: u32, samples: u32, flags: u32, state: u64) -> u64 {
        let heap = self.words(160, &[1]);
        let desc = self.words(
            192,
            &[3, 0, 0, 0, 4, 0, 4, 0x10001, format, samples, 0, 0, flags],
        );
        self.make(Interface::Resource12, 27, &[heap, 0, desc, state, 0])
    }
    fn descriptor(&mut self, resource: u64, kind: u32) -> u64 {
        let desc = self.words(256, &[kind, 1, 0, 0]);
        let heap = self.make(Interface::DescriptorHeap12, 14, &[desc]);
        let out = self.host.base + 64;
        self.call(heap, 9, &[out]).unwrap();
        let address = memory::pointer(&self.host, out).unwrap();
        self.call(self.device, 18 + kind, &[resource, 0, address])
            .unwrap();
        address
    }
    fn submit(&mut self, list: u64) -> Result<u64> {
        self.call(list, 9, &[])?;
        let lists = self.ptr(288, list);
        self.call(self.queue, 10, &[1, lists])
    }
}

#[test]
fn render_pass_captures_descriptors_and_clears_each_selected_aspect() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut f = Fixture::new(width);
        let original = f.texture(28, 1, 1, 4);
        let replacement = f.texture(28, 1, 1, 0x800);
        let depth = f.texture(45, 1, 2, 0x10);
        let rtv = f.descriptor(original, 2);
        let dsv = f.descriptor(depth, 3);
        let list = f.list();
        let colors = f.ptr(320, rtv);
        f.words(
            320 + f.width,
            &[2, 28, 1f32.to_bits(), 0, 0, 1f32.to_bits(), 1],
        );
        let depth = f.ptr(416, dsv);
        f.words(
            416 + f.width,
            &[2, 45, 0.375f32.to_bits(), 111, 0, 0, 2, 45, 0, 23, 0, 0, 1],
        );
        f.words(
            416 + f.width + 48 + if f.width == 4 { 32 } else { 56 },
            &[1],
        );
        f.call(list, 68, &[1, colors, depth, 0]).unwrap();
        f.call(f.device, 20, &[replacement, 0, rtv]).unwrap();
        f.call(original, 2, &[]).unwrap();
        f.words(320 + f.width, &[0; 7]);
        f.call(list, 69, &[]).unwrap();
        f.submit(list).unwrap();
        assert_eq!(f.gpu.colors.len(), 1);
        assert_eq!(f.gpu.colors[0].1, [1., 0., 0., 1.]);
        assert_eq!(f.gpu.depth, [(Some(0.375), None), (None, Some(23))]);
    }
}

#[test]
fn render_pass_scope_errors_never_reach_submission() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut f = Fixture::new(width);
        let target = f.texture(28, 1, 1, 4);
        let rtv = f.descriptor(target, 2);
        let colors = f.ptr(320, rtv);
        f.words(
            320 + f.width,
            &[2, 28, 1f32.to_bits(), 0, 0, 1f32.to_bits(), 1],
        );
        for case in 0..10 {
            let list = f.list();
            let flags = if case == 5 { 2 } else { 0 };
            f.words(
                320 + f.width,
                &[
                    if case == 8 { 3 } else { 2 },
                    28,
                    0,
                    0,
                    0,
                    0,
                    if case == 9 { 3 } else { 1 },
                ],
            );
            if case != 1 {
                f.call(list, 68, &[1, colors, 0, flags]).unwrap();
            }
            match case {
                2 => {
                    f.call(list, 68, &[1, colors, 0, 0]).unwrap();
                }
                3 => {
                    f.call(list, 46, &[0, 0, 0, 0]).unwrap();
                }
                4 => {
                    f.call(list, 51, &[target, 0]).unwrap();
                }
                7 => {
                    let barrier = f.words(600, &[1, 0, 0, 0, 0, 0, 0, 0]);
                    f.call(list, 26, &[1, barrier]).unwrap();
                }
                6 => {
                    let barrier = f.host.base + 600;
                    f.ptr(608, target);
                    f.words(608 + f.width, &[u32::MAX, 4, 0x800]);
                    f.call(list, 26, &[1, barrier]).unwrap();
                }
                _ => {}
            }
            if case != 0 {
                f.call(list, 69, &[]).unwrap();
            }
            assert_eq!(
                f.call(list, 9, &[]),
                Err(if case == 5 {
                    Error::UNSUPPORTED
                } else {
                    Error::INVALID_ARGUMENT
                })
            );
        }
        assert!(f.gpu.colors.is_empty());
    }
}

#[test]
fn render_pass_only_binds_active_targets_and_preflights_the_last_one() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        for invalid in [false, true] {
            let mut f = Fixture::new(width);
            let unused = f.texture(28, 1, 1, 0x800);
            let target = f.texture(28, 1, 1, 4);
            let inactive = f.descriptor(unused, 2);
            let active = f.descriptor(target, 2);
            let list = f.list();
            let stride = if f.width == 4 { 60 } else { 88 };
            let colors = f.ptr(320, inactive);
            f.words(320 + f.width, &[3, 0, 0, 0, 0, 0, 3]);
            f.ptr(320 + stride, active);
            f.words(320 + stride + f.width, &[2, 28, 0, 1f32.to_bits(), 0, 0, 0]);
            if invalid {
                f.ptr(320 + 2 * stride, inactive);
                f.words(320 + 2 * stride + f.width, &[1, 0, 0, 0, 0, 0, 1]);
            }
            f.call(list, 68, &[if invalid { 3 } else { 2 }, colors, 0, 0])
                .unwrap();
            f.call(list, 69, &[]).unwrap();
            if invalid {
                assert_eq!(f.submit(list), Err(Error::INVALID_ARGUMENT));
                assert!(f.gpu.colors.is_empty());
            } else {
                f.submit(list).unwrap();
                assert_eq!(f.gpu.colors.len(), 1);
            }
        }
    }
}
