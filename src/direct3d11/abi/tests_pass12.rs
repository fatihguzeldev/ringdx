use super::*;
use crate::graphics::{
    Image, PixelFormat,
    modern::{Predicate, ResolveMode, ResolveRegion, TextureAspect, TextureSupport},
};

#[derive(Default)]
struct Gpu {
    colors: Vec<(u64, [f32; 4])>,
    integers: Vec<(u32, [u32; 4])>,
    resolved: Vec<(TextureAspect, ResolveMode)>,
    depth: Vec<(Option<f32>, Option<u8>)>,
}
impl Renderer for Gpu {
    fn supports_resolve_region(&self, _: ResolveRegion<'_>) -> bool {
        true
    }
    fn resolve_region(
        &mut self,
        r: ResolveRegion<'_>,
        _: Option<&Predicate>,
    ) -> std::result::Result<(), RenderError> {
        assert_eq!(r.extent(), Some([2, 3]));
        assert_eq!(r.origin, [1, 0]);
        assert_eq!(r.region.top, 1);
        self.resolved.push((r.aspect, r.mode));
        Ok(())
    }
    fn clear(&mut self, operation: Clear<'_>) -> std::result::Result<(), RenderError> {
        self.colors
            .push((operation.target.id(), operation.color.unwrap()));
        Ok(())
    }
    fn supports_pattern_clear(&self) -> bool {
        true
    }
    fn supports_integer_target_clear(&self) -> bool {
        true
    }
    fn clear_integer_target(
        &mut self,
        target: &Image,
        value: [u32; 4],
        _: &[crate::graphics::Rect],
        _: Option<&Predicate>,
    ) -> std::result::Result<(), RenderError> {
        self.integers.push((target.sample_count(), value));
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
            shader_load: true,
            typed_uav_store: !format.is_depth(),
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
        let mut process = Process::new(factory().at_current_snapshot_with_flags(1));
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
        self.execute(&[list])
    }
    fn execute(&mut self, lists: &[u64]) -> Result<u64> {
        for (i, &list) in lists.iter().enumerate() {
            self.ptr(288 + i * self.width, list);
        }
        self.call(self.queue, 10, &[lists.len() as u64, self.host.base + 288])
    }
}

#[test]
fn partial_renderer_does_not_advertise_render_passes() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut f = Fixture::new(width);
        let output = f.words(288, &[u32::MAX; 2]);
        assert_eq!(
            f.call(f.device, 13, &[47, output, 8]),
            Err(Error::INVALID_ARGUMENT)
        );
        assert_eq!(&f.host.memory[288..296], &[255; 8]);
        f.call(f.device, 13, &[47, output, 4]).unwrap();
        assert_eq!(&f.host.memory[288..296], &[0, 0, 0, 0, 255, 255, 255, 255]);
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
fn local_depth_and_stencil_accept_a_matching_read_only_raster_view() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        for plane in 0..=1 {
            let mut f = Fixture::new(width);
            let texture = f.texture(45, 1, 2, 0x10);
            let view = f.descriptor(texture, 3);
            let list = f.list();
            let pass = f.ptr(320, view);
            let begin = 320 + f.width;
            let end = begin + 48;
            let stride = if f.width == 4 { 32 } else { 56 };
            for i in 0..2 {
                f.words(begin + i * 24, &[2, 45, 0.25f32.to_bits(), 11, 0, 0]);
                f.words(end + i * stride, &[if i == plane { 5 } else { 1 }]);
            }
            f.call(list, 68, &[0, 0, pass, 0]).unwrap();
            f.call(list, 69, &[]).unwrap();
            // Transition one plane to DEPTH_READ | PIXEL_SHADER_RESOURCE.
            // The sibling remains writable through the new DSV.
            let barrier = f.words(600, &[0, 0]);
            f.ptr(608, texture);
            f.words(608 + f.width, &[plane as u32, 0x10, 0xa0]);
            f.call(list, 26, &[1, barrier]).unwrap();
            let desc = f.words(704, &[45, 3, 1 << plane, 0, 0, 0]);
            f.call(f.device, 21, &[texture, desc, view]).unwrap();
            f.words(begin + plane * 24, &[5, 0, 0]);
            f.words(end + plane * stride, &[1]);
            f.call(list, 68, &[0, 0, pass, 8 << plane]).unwrap();
            f.call(list, 69, &[]).unwrap();
            f.submit(list).unwrap();
            assert_eq!(f.gpu.depth.len(), 3);
            assert_eq!(f.gpu.depth[2], f.gpu.depth[1 - plane]);

            for flags in [0, 8 << (1 - plane)] {
                let invalid = f.list();
                f.words(begin + plane * 24, &[1]);
                f.call(invalid, 68, &[0, 0, pass, flags]).unwrap();
                f.call(invalid, 69, &[]).unwrap();
                assert_eq!(f.call(invalid, 9, &[]), Err(Error::INVALID_ARGUMENT));
            }
        }
    }
}

#[test]
fn closed_list_cannot_carry_a_render_pass_into_its_next_recording() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut f = Fixture::new(width);
        let target = f.texture(28, 1, 1, 4);
        let rtv = f.descriptor(target, 2);
        let colors = f.ptr(320, rtv);
        f.words(320 + f.width, &[2, 28, 0, 0, 0, 0, 1]);
        let list = f.list();
        f.call(list, 9, &[]).unwrap();
        f.call(list, 68, &[1, colors, 0, 0]).unwrap();
        let allocator = f.make(Interface::CommandAllocator12, 9, &[0]);
        f.call(list, 10, &[allocator, 0]).unwrap();
        f.call(list, 68, &[1, colors, 0, 0]).unwrap();
        f.call(list, 69, &[]).unwrap();
        f.submit(list).unwrap();
        assert_eq!(f.gpu.colors.len(), 1);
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
            let flags = if case == 5 { 32 } else { 0 };
            f.words(
                320 + f.width,
                &[
                    if case == 8 { 7 } else { 2 },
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

#[test]
fn render_pass_resolve_captures_only_bound_planes_and_preserves_source_state() {
    use TextureAspect::{Color, Depth, Stencil};
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        for (aspect, invalid) in [
            (Color, false),
            (Depth, false),
            (Stencil, false),
            (Color, true),
        ] {
            let mut f = Fixture::new(width);
            let list = f.list();
            let (format, flags, state, kind, mode) = if aspect == Color {
                (28, 1, 4, 2, 3)
            } else {
                (45, 2, 0x10, 3, 2)
            };
            let source = f.texture(format, 4, flags, state);
            let dest = f.texture(format, 1, flags, 0x1000);
            let view = f.descriptor(source, kind);
            let descriptor = f.ptr(320, view);
            let n = f.width;
            let end_size = if n == 4 { 32 } else { 56 };
            let mut end = 320 + n + 24;
            let plane = u32::from(aspect == Stencil);
            if aspect != Color {
                end += 24;
                let other = 1 - plane as usize;
                f.words(320 + n + other * 24, &[3]);
                f.words(end + other * end_size, &[3]);
                end += plane as usize * end_size;
            }
            f.words(320 + n + plane as usize * 24, &[1]);
            f.words(end, &[2]);
            let src = if invalid {
                f.texture(format, 4, flags, state)
            } else {
                source
            };
            f.ptr(end + n, src);
            f.ptr(end + 2 * n, dest);
            f.words(end + 3 * n, &[1]);
            let params = f.words(512, &[plane, plane, 1, 0, 0, 1, 2, 4]);
            f.ptr(end + 4 * n, params);
            f.words(end + 5 * n, &[format, mode, 1]);
            let args = if aspect == Color {
                [1, descriptor, 0, 0]
            } else {
                [0, 0, descriptor, 0]
            };
            f.call(list, 68, &args).unwrap();
            f.call(list, 69, &[]).unwrap();
            if invalid {
                assert_eq!(f.call(list, 9, &[]), Err(Error::INVALID_ARGUMENT));
                continue;
            }
            f.words(512, &[u32::MAX; 8]);
            let barrier = f.host.base + 600;
            f.ptr(608, source);
            f.words(608 + n, &[plane, state as u32, 0x800]);
            f.call(list, 26, &[1, barrier]).unwrap();
            f.submit(list).unwrap();
            assert_eq!(
                f.gpu.resolved,
                [(
                    aspect,
                    if aspect == Color {
                        ResolveMode::Average
                    } else {
                        ResolveMode::Max
                    }
                )]
            );
        }
    }
}

#[test]
fn suspended_render_pass_preserves_all_access_operations_across_lists() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut f = Fixture::new(width);
        let source = f.texture(28, 4, 1, 4);
        let dest = f.texture(28, 1, 1, 0x1000);
        let other = f.texture(28, 1, 1, 0x1000);
        let n = f.width;
        let end = 320 + n + 24;
        let mut record = |flags: u64, output, work: bool| {
            let list = f.list();
            let view = f.descriptor(source, 2);
            let desc = f.ptr(320, view);
            f.words(320 + n, &[2, 28, 0, 0, 0, 1f32.to_bits(), 2]);
            f.ptr(end + n, source);
            f.ptr(end + 2 * n, output);
            f.words(end + 3 * n, &[1]);
            let params = f.words(512, &[0, 0, 1, 0, 0, 1, 2, 4]);
            f.ptr(end + 4 * n, params);
            f.words(end + 5 * n, &[28, 3, 1]);
            if flags == 4 && work {
                f.call(list, 51, &[source, 0]).unwrap();
            }
            f.call(list, 68, &[1, desc, 0, flags]).unwrap();
            // Begin captures the attachment. The nested resolve array may
            // be reused once EndRenderPass returns.
            f.call(f.device, 20, &[output, 0, view]).unwrap();
            f.call(list, 69, &[]).unwrap();
            f.words(512, &[0; 8]);
            if flags == 2 && work {
                f.call(list, 51, &[source, 0]).unwrap();
            }
            let closed = f.call(list, 9, &[]);
            if work {
                assert_eq!(closed, Err(Error::INVALID_ARGUMENT));
            } else {
                closed.unwrap();
            }
            list
        };
        record(2, dest, true);
        record(4, dest, true);
        let last = record(4, dest, false);
        let middle = record(6, dest, false);
        let first = record(2, dest, false);
        let different = record(5, other, false);
        for resource in [source, dest, other] {
            f.call(resource, 2, &[]).unwrap();
        }
        for group in [
            &[first][..],
            &[last],
            &[first, middle],
            &[first, first, last],
        ] {
            assert_eq!(f.execute(group), Err(Error::INVALID_ARGUMENT));
        }
        assert!(f.gpu.colors.is_empty());
        assert!(f.gpu.resolved.is_empty());
        f.execute(&[first, middle, last]).unwrap();
        f.execute(&[first, different]).unwrap();
        assert_eq!(f.gpu.colors.len(), 5);
        assert_eq!(
            f.gpu.resolved,
            [(TextureAspect::Color, ResolveMode::Average); 5]
        );
    }
}

#[test]
fn local_pass_access_matches_surface_and_border_across_recordings() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        for (access, state, split, border) in [
            (4, 4, false, 0),
            (4, 4, true, 0),
            (5, 0x80, false, 2),
            (5, 0x40, true, 1),
            (6, 8, true, 3),
        ] {
            let mut f = Fixture::new(width);
            let target = f.texture(28, 1, if access == 6 { 5 } else { 1 }, 4);
            let rtv = f.descriptor(target, 2);
            let n = f.width;
            let desc = f.ptr(320, rtv);
            f.words(320 + n, &[2, 28, 0, 0, 0, 1f32.to_bits(), access]);
            f.words(320 + 2 * n + 24, &[border, border]);
            let first = f.list();
            f.call(first, 68, &[1, desc, 0, if split { 2 } else { 0 }])
                .unwrap();
            f.call(first, 69, &[]).unwrap();
            let last = if split {
                f.call(first, 9, &[]).unwrap();
                f.list()
            } else {
                first
            };
            if state != 4 {
                f.ptr(608, target);
                f.words(608 + n, &[0, 4, state]);
                f.call(last, 26, &[1, f.host.base + 600]).unwrap();
            }
            f.words(320 + n, &[access, border, border, 0, 0, 0, 1]);
            f.call(last, 68, &[1, desc, 0, if split { 4 } else { 0 }])
                .unwrap();
            f.call(last, 69, &[]).unwrap();
            f.call(last, 9, &[]).unwrap();
            if split {
                f.execute(&[first, last]).unwrap();
            } else {
                f.execute(&[last]).unwrap();
            }
            assert_eq!(f.gpu.colors.len(), 1);
        }
    }
}

#[test]
fn unmatched_local_passes_never_publish_the_first_clear() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        for case in 0..6 {
            let mut f = Fixture::new(width);
            let target = f.texture(28, 1, 1, 4);
            let other = f.texture(28, 1, 1, 4);
            let rtv = f.descriptor(target, 2);
            let n = f.width;
            let desc = f.ptr(320, rtv);
            let kind = if case == 2 { 4 } else { 5 };
            f.words(320 + n, &[2, 28, 0, 0, 0, 1f32.to_bits(), kind]);
            f.words(320 + 2 * n + 24, &[1, 2]);
            let first = f.list();
            f.call(first, 68, &[1, desc, 0, u64::from(case == 5) * 2])
                .unwrap();
            f.call(first, 69, &[]).unwrap();
            let last = if case == 5 {
                f.call(first, 9, &[]).unwrap();
                f.list()
            } else {
                first
            };
            if case == 1 {
                f.call(first, 51, &[target, 0]).unwrap();
            }
            if case == 3 {
                f.call(f.device, 20, &[other, 0, rtv]).unwrap();
            }
            if case >= 3 {
                f.words(320 + n, &[5, 1, if case == 3 { 2 } else { 3 }, 0, 0, 0, 1]);
                f.call(last, 68, &[1, desc, 0, u64::from(case == 5) * 4])
                    .unwrap();
                f.call(last, 69, &[]).unwrap();
            }
            let result = if case == 5 {
                f.call(last, 9, &[]).unwrap();
                f.execute(&[first, last])
            } else {
                f.call(last, 9, &[])
            };
            assert_eq!(result, Err(Error::INVALID_ARGUMENT));
            assert!(f.gpu.colors.is_empty());
        }
    }
}

#[test]
fn no_access_can_bridge_passes_but_used_planes_must_leave_it_before_chain_end() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        for (split, restore) in [(false, false), (false, true), (true, false), (true, true)] {
            let mut f = Fixture::new(width);
            let target = f.texture(28, 1, 1, 4);
            let rtv = f.descriptor(target, 2);
            let desc = f.ptr(320, rtv);
            let n = f.width;
            let first = f.list();
            f.words(320 + n, &[2, 28, 0, 0, 0, 1f32.to_bits(), 1]);
            let placeholder = 320 + if n == 4 { 60 } else { 88 };
            f.ptr(placeholder, rtv);
            f.words(placeholder + n, &[3, 0, 0, 0, 0, 0, 3]);
            f.call(first, 68, &[2, desc, 0, if split { 2 } else { 0 }])
                .unwrap();
            f.call(first, 69, &[]).unwrap();
            let last = if split {
                f.call(first, 9, &[]).unwrap();
                f.list()
            } else {
                first
            };
            f.words(320 + n, &[3, 0, 0, 0, 0, 0, 3]);
            f.call(last, 68, &[1, desc, 0, if split { 4 } else { 0 }])
                .unwrap();
            f.call(last, 69, &[]).unwrap();
            if restore {
                f.words(320 + n + 24, &[1]);
                f.call(last, 68, &[1, desc, 0, 0]).unwrap();
                f.call(last, 69, &[]).unwrap();
            }
            let result = if split {
                f.call(last, 9, &[]).unwrap();
                f.execute(&[first, last])
            } else {
                f.submit(last)
            };
            if restore {
                result.unwrap();
                assert_eq!(f.gpu.colors.len(), 1);
            } else {
                assert_eq!(result, Err(Error::INVALID_ARGUMENT));
                assert!(f.gpu.colors.is_empty());
            }
        }
    }
}

#[test]
fn enhanced_barrier_batches_capture_inputs_and_preflight_before_any_clear() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut f = Fixture::new(width);
        let target = f.texture(28, 1, 1, 0);
        let rtv = f.descriptor(target, 2);
        let heap = f.words(160, &[1]);
        let desc = f.words(192, &[1, 0, 0, 0, 16, 0, 1, 0x10001, 0, 1, 0, 1, 0]);
        let buffer = f.make(Interface::Resource12, 27, &[heap, 0, desc, 0, 0]);
        let groups = f.words(320, &[0, 1]);
        let stride = 8 + f.width;
        let global = f.words(400, &[1, 1, 0, 0]);
        f.ptr(328, global);
        let texture = f.words(416, &[1, 0x40, 0, 8, 0, 2]);
        f.ptr(440, target);
        f.words(440 + f.width, &[0, 1, 0, 1, 0, 1, 0]);
        f.words(320 + stride, &[1, 1]);
        f.ptr(328 + stride, texture);
        let data = f.words(480, &[1, 0x200, 0, 0x400]);
        f.ptr(496, buffer);
        f.words(504, &[0, 0, 16, 0]);
        f.words(320 + stride * 2, &[2, 1]);
        f.ptr(328 + stride * 2, data);
        let colors = f.ptr(544, rtv);
        f.words(
            544 + f.width,
            &[2, 28, 1f32.to_bits(), 0, 0, 1f32.to_bits(), 1],
        );
        let list = |f: &mut Fixture| {
            let alloc = f.make(Interface::CommandAllocator12, 9, &[0]);
            f.make(Interface::GraphicsCommandList12_7, 12, &[0, 0, alloc, 0])
        };
        let bad = list(&mut f);
        f.words(508, &[1]);
        f.call(bad, 80, &[3, groups]).unwrap();
        assert_eq!(f.call(bad, 9, &[]), Err(Error::INVALID_ARGUMENT));
        f.words(508, &[0]);
        let valid = list(&mut f);
        let frame = frame(&mut f.host, 800, &[valid, 3, groups], None);
        let done = ready(f.process.invoke_frame(&mut f.host, &mut f.gpu, 80, frame)).unwrap();
        assert_eq!(
            done.x86_stack_argument_bytes,
            if f.width == 4 { 12 } else { 0 }
        );
        f.call(valid, 68, &[1, colors, 0, 0]).unwrap();
        f.call(valid, 69, &[]).unwrap();
        f.call(valid, 9, &[]).unwrap();
        let wrong = list(&mut f);
        f.words(416, &[0x40, 1, 0, 0, 7, 0]);
        f.call(wrong, 80, &[1, groups + stride as u64]).unwrap();
        f.call(wrong, 9, &[]).unwrap();
        assert_eq!(f.execute(&[valid, wrong]), Err(Error::INVALID_ARGUMENT));
        assert!(f.gpu.colors.is_empty());
        f.execute(&[valid]).unwrap();
        assert_eq!(f.gpu.colors.len(), 1);
    }
}

#[test]
fn device10_initial_layout_is_distinct_from_legacy_state_for_all_allocations() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut f = Fixture::new(width);
        let device = f.host.store(96, &Interface::Device12_10.iid());
        let out = f.host.base + 64;
        f.call(f.device, 0, &[device, out]).unwrap();
        f.device = memory::pointer(&f.host, out).unwrap();
        let props = f.words(160, &[1]);
        let desc = f.words(
            192,
            &[3, 0, 0, 0, 4, 0, 4, 0x10001, 28, 1, 0, 0, 1, 0, 0, 0],
        );
        let riid = f.host.store(112, &Interface::Resource12.iid());
        // Layout 2 means RENDER_TARGET, while legacy state 2 means INDEX_BUFFER.
        let target = f.make(Interface::Resource12, 76, &[props, 0, desc, 2, 0, 0, 0, 0]);
        let view = f.descriptor(target, 2);
        let list = f.list();
        let colors = f.ptr(320, view);
        f.words(320 + f.width, &[2, 28, 0, 0, 0, 1f32.to_bits(), 1]);
        f.call(list, 68, &[1, colors, 0, 0]).unwrap();
        f.call(list, 69, &[]).unwrap();
        f.submit(list).unwrap();
        assert_eq!(f.gpu.colors.len(), 1);
        assert_eq!(
            f.call(f.device, 76, &[props, 0, desc, 4, 0, 0, 0, 0, riid, 0]),
            Err(Error::INVALID_ARGUMENT)
        );
        assert_eq!(
            f.call(f.device, 76, &[props, 0, desc, 2, 0, 0, 1, 0, riid, 0]),
            Err(Error::UNSUPPORTED)
        );
        let heap_desc = f.words(368, &[131072, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0xc0, 0]);
        let heap = f.make(Interface::Heap12, 28, &[heap_desc]);
        let undefined = u64::from(u32::MAX);
        let buffer = f.words(
            192,
            &[1, 0, 0, 0, 65536, 0, 1, 0x10001, 0, 1, 0, 1, 0, 0, 0, 0],
        );
        let mut args = vec![f.device, heap, 65536];
        if f.width == 4 {
            args.push(0);
        }
        args.extend([buffer, undefined, 0, 0, 0, riid, out]);
        let frame = frame(&mut f.host, 800, &args, None);
        let ret = ready(f.process.invoke_frame(&mut f.host, &mut f.gpu, 77, frame)).unwrap();
        assert_eq!(ret.value, ReturnValue::HResult(0));
        assert_eq!(
            ret.x86_stack_argument_bytes,
            if f.width == 4 { 44 } else { 0 }
        );
        assert_eq!(
            f.call(f.device, 77, &[heap, 0, buffer, 0, 0, 0, 0, riid, 0]),
            Err(Error::INVALID_ARGUMENT)
        );
        assert_eq!(
            f.call(f.device, 78, &[buffer, undefined, 0, 0, 0, 0, riid, 0]),
            Ok(1)
        );
        assert_eq!(
            f.call(f.device, 78, &[buffer, 0, 0, 0, 0, 0, riid, 0]),
            Err(Error::INVALID_ARGUMENT)
        );
    }
}

#[test]
fn fence_barriers_keep_wide_values_and_retain_the_fence_after_release() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut f = Fixture::new(width);
        let local = f.make(Interface::Fence12_1, 36, &[0, 8]);
        let external = f.make(Interface::Fence12_1, 36, &[0, 24]);
        assert_eq!(f.call(local, 8, &[]), Ok(u64::MAX));
        assert_eq!(f.call(external, 11, &[]), Ok(24));
        let list = |f: &mut Fixture| {
            let a = f.make(Interface::CommandAllocator12, 9, &[0]);
            f.make(Interface::GraphicsCommandList12_11, 12, &[0, 0, a, 0])
        };
        let high = 0x1234_5678_9abc_def0u64;
        let fences = f.ptr(400, external);
        let values = f.host.store(416, &high.to_le_bytes());
        let invalid = list(&mut f);
        f.call(invalid, 86, &[0, 0, 1, fences, values]).unwrap();
        assert_eq!(f.call(invalid, 9, &[]), Err(Error::UNSUPPORTED));
        let valid = list(&mut f);
        let mut args = vec![valid, 0, 0, local, high];
        if f.width == 4 {
            args.push(high >> 32);
        }
        let frame = frame(&mut f.host, 800, &args, None);
        let done = ready(f.process.invoke_frame(&mut f.host, &mut f.gpu, 87, frame)).unwrap();
        assert_eq!(
            done.x86_stack_argument_bytes,
            if f.width == 4 { 24 } else { 0 }
        );
        f.ptr(400, local);
        f.call(valid, 86, &[0, 0, 1, fences, values]).unwrap();
        f.call(valid, 87, &[0, 0, external, high]).unwrap();
        f.call(local, 2, &[]).unwrap();
        f.submit(valid).unwrap();
        assert_eq!(f.call(external, 8, &[]), Ok(high));
    }
}

#[test]
fn fence_barrier_split_keeps_old_access_and_transitions_layout_once() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut f = Fixture::new(width);
        let local = f.make(Interface::Fence12_1, 36, &[0, 8]);
        let external = f.make(Interface::Fence12_1, 36, &[0, 24]);
        let tex = f.texture(28, 1, 1, 0);
        let group = f.words(320, &[1, 1]);
        let data = f.words(384, &[0, 64, 1 << 31, 8, 0, 2]);
        f.ptr(328, data);
        f.ptr(408, tex);
        f.words(408 + f.width, &[0, 1, 0, 1, 0, 1, 0]);
        let fences = f.ptr(480, local);
        let values = f.host.store(496, &9u64.to_le_bytes());
        let list = |f: &mut Fixture| {
            let a = f.make(Interface::CommandAllocator12, 9, &[0]);
            f.make(Interface::GraphicsCommandList12_11, 12, &[0, 0, a, 0])
        };
        for kind in 0..4 {
            let cmd = list(&mut f);
            f.words(384, &[0, 64, 1 << 31, 8, 0, 2]);
            f.call(cmd, 80, &[1, group]).unwrap();
            f.words(384, &[64, 0, 8, 128, 2, 6]);
            f.call(cmd, 87, &[1, group, local, 9]).unwrap();
            if kind == 0 {
                f.words(384, &[1, 1, 128, 8, 6, 2]);
                f.call(cmd, 87, &[1, group, local, 10]).unwrap();
            } else {
                f.words(
                    384,
                    &[
                        0,
                        16,
                        if kind == 1 { 0 } else { 8 },
                        128,
                        u32::MAX,
                        u32::MAX,
                    ],
                );
                f.call(cmd, 86, &[1, group, 1, fences, values]).unwrap();
                if kind == 2 {
                    f.words(384, &[16, 64, 128, 8, 6, 2]);
                    f.call(cmd, 86, &[1, group, 1, fences, values]).unwrap();
                    f.words(384, &[64, 16, 8, 128, 2, 6]);
                    f.call(cmd, 86, &[1, group, 1, fences, values]).unwrap();
                }
            }
            f.words(384, &[1, 0, 128, 0x4000_0000, 6, 6]);
            f.call(cmd, 87, &[1, group, external, 11]).unwrap();
            if kind == 3 {
                f.submit(cmd).unwrap();
                assert_eq!(f.call(external, 8, &[]), Ok(11));
            } else {
                f.call(cmd, 9, &[]).unwrap();
                assert_eq!(f.execute(&[cmd]), Err(Error::INVALID_ARGUMENT));
                assert_eq!(f.call(external, 8, &[]), Ok(0));
            }
        }
    }
}

fn bound_list(f: &mut Fixture, kind: u64) -> u64 {
    let allocator = f.make(Interface::CommandAllocator12, 9, &[kind]);
    f.make(
        Interface::GraphicsCommandList12_12,
        12,
        &[0, kind, allocator, 0],
    )
}

#[test]
fn bound_clears_inherit_caller_views_and_capture_only_selected_regions() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut f = Fixture::new(width);
        let bundle = bound_list(&mut f, 1);
        let one = 1f32.to_bits();
        let values = f.words(320, &[one, 0, 0, one, 0, one, 0, one]);
        let counts = f.words(368, &[u32::MAX, 2]);
        let pointers = f.ptr(384, 1); // This pointer belongs to the unselected slot.
        let boxes = f.words(416, &[0, 0, 1, 4, 4, 2, 0, 0, 0, 9, 9, 9]);
        f.ptr(384 + f.width, boxes);
        f.call(bundle, 95, &[2, values, counts, pointers]).unwrap();
        f.call(bundle, 94, &[3, 2f32.to_bits().into(), 9, 0, 0])
            .unwrap();
        f.call(bundle, 9, &[]).unwrap();
        f.words(320, &[0; 8]);
        f.words(416, &[0; 12]);
        let list = f.list();
        let a = f.texture(28, 1, 1, 4);
        let b = f.texture(28, 1, 1, 4);
        let d = f.texture(45, 1, 2, 0x10);
        let a = f.descriptor(a, 2);
        let b = f.descriptor(b, 2);
        let d = f.descriptor(d, 3);
        let colors = f.ptr(320, a);
        f.ptr(320 + f.width, b);
        let depth = f.ptr(368, d);
        f.call(list, 46, &[2, colors, 0, depth]).unwrap();
        f.call(list, 27, &[bundle]).unwrap();
        f.submit(list).unwrap();
        assert_eq!(f.gpu.colors.len(), 1);
        assert_eq!(f.gpu.colors[0].1, [0., 1., 0., 1.]);
        assert_eq!(f.gpu.depth, [(Some(1.), Some(9))]);
    }
}

#[test]
fn bound_clear_targets_compacted_pass_slots_and_preflights_all_selected_views() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        for mask in [1, 3, 256] {
            let mut f = Fixture::new(width);
            let list = bound_list(&mut f, 0);
            let unused = f.texture(28, 1, 1, 0x800);
            let target = f.texture(28, 1, 1, 4);
            let inactive = f.descriptor(unused, 2);
            let active = f.descriptor(target, 2);
            let stride = if f.width == 4 { 60 } else { 88 };
            let colors = f.ptr(320, inactive);
            f.words(320 + f.width, &[3, 0, 0, 0, 0, 0, 3]);
            f.ptr(320 + stride, active);
            f.words(320 + stride + f.width, &[1, 0, 0, 0, 0, 0, 1]);
            f.call(list, 68, &[2, colors, 0, 0]).unwrap();
            let values = f.words(320, &[1f32.to_bits(); 8]);
            f.call(list, 95, &[mask, values, 0, 0]).unwrap();
            f.call(list, 69, &[]).unwrap();
            if mask == 1 {
                f.submit(list).unwrap();
                assert_eq!(f.gpu.colors.len(), 1);
                assert_eq!(f.gpu.colors[0].1, [1.; 4]);
            } else {
                assert_eq!(f.submit(list), Err(Error::INVALID_ARGUMENT));
                assert!(f.gpu.colors.is_empty());
            }
        }
    }
}

#[test]
fn bound_clear_requires_both_region_arrays_and_allows_null_entries() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut f = Fixture::new(width);
        let value = f.words(320, &[1f32.to_bits(); 4]);
        let count = f.words(344, &[2]);
        let pointer = f.ptr(360, 0);
        for (counts, pointers) in [(count, 0), (0, pointer)] {
            let list = bound_list(&mut f, 0);
            f.call(list, 95, &[1, value, counts, pointers]).unwrap();
            assert_eq!(f.call(list, 9, &[]), Err(Error::INVALID_ARGUMENT));
        }
        let list = bound_list(&mut f, 0);
        let target = f.texture(28, 1, 1, 4);
        let view = f.descriptor(target, 2);
        let views = f.ptr(384, view);
        f.call(list, 46, &[1, views, 0, 0]).unwrap();
        f.call(list, 95, &[1, value, count, pointer]).unwrap();
        f.submit(list).unwrap();
        assert_eq!(f.gpu.colors.len(), 1);
    }
}

#[test]
fn bound_integer_clears_retain_channels_above_float_precision() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        for (format, samples) in [(42, 4), (43, 1)] {
            let mut f = Fixture::new(width);
            let list = bound_list(&mut f, 0);
            let target = f.texture(format, samples, 1, 4);
            let view = f.descriptor(target, 2);
            let views = f.ptr(384, view);
            let words = [0xff80_00ff, 0x0100_0001, u32::MAX, 0x8000_0001];
            let values = f.words(416, &words);
            f.call(list, 46, &[1, views, 0, 0]).unwrap();
            f.call(list, 95, &[1, values, 0, 0]).unwrap();
            f.submit(list).unwrap();
            assert_eq!(f.gpu.integers, [(samples, words)]);
        }
    }
}

#[test]
fn integer_clear_data_truncates_then_sign_extends_narrow_target_channels() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut f = Fixture::new(width);
        let list = bound_list(&mut f, 0);
        let target = f.texture(32, 4, 1, 4);
        let view = f.descriptor(target, 2);
        let views = f.ptr(384, view);
        let words = [0x17f, 0x180, 0x100, 0x1ff];
        let values = f.words(416, &words);
        f.call(list, 46, &[1, views, 0, 0]).unwrap();
        f.call(list, 95, &[1, values, 0, 0]).unwrap();
        let packed = f.texture(25, 4, 1, 0x400);
        let desc = f.ptr(448, packed);
        f.words(448 + f.width, &[0, 1025, 2048, 0xffff, 4, 0]);
        f.ptr(448 + f.width + 24, 0);
        f.call(list, 96, &[1, desc]).unwrap();
        f.submit(list).unwrap();
        assert_eq!(
            f.gpu.integers,
            [(4, [127, 0xffff_ff80, 0, u32::MAX]), (4, [1, 0, 1023, 0])]
        );
    }
}

#[test]
fn async_region_resolve_excludes_sampler_feedback_modes() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut f = Fixture::new(width);
        let iid = f.host.store(96, &Interface::Device12_8.iid());
        let out = f.host.base + 64;
        f.call(f.device, 0, &[iid, out]).unwrap();
        f.device = memory::pointer(&f.host, out).unwrap();
        let heap = f.words(160, &[1]);
        let desc = f.words(
            192,
            &[3, 0, 0, 0, 16, 0, 16, 0x10001, 189, 1, 0, 0, 4, 4, 4, 1],
        );
        let map = f.make(Interface::Resource12_2, 69, &[heap, 0, desc, 8, 0, 0]);
        let bytes = f.texture(62, 1, 0, 0x800);
        let all = u64::from(u32::MAX);
        for (dest, source, mode) in [(map, bytes, 4), (bytes, map, 5)] {
            for slot in [64, 92] {
                let list = bound_list(&mut f, 0);
                f.call(list, slot, &[dest, all, 0, 0, source, all, 0, 62, mode])
                    .unwrap();
                assert_eq!(
                    f.call(list, 9, &[]),
                    if slot == 64 {
                        Ok(0)
                    } else {
                        Err(Error::INVALID_ARGUMENT)
                    }
                );
            }
        }
    }
}

#[test]
fn empty_async_batches_still_respect_recording_scope() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut f = Fixture::new(width);
        for (slot, n) in [(88, 6), (89, 2), (90, 3), (96, 2), (97, 2)] {
            for kind in [0, 1, 2, 3] {
                let list = bound_list(&mut f, kind);
                f.call(list, slot, &[0; 6][..n]).unwrap();
                let valid = kind != 1 && !(kind == 3 && slot >= 96);
                assert_eq!(
                    f.call(list, 9, &[]),
                    if valid {
                        Ok(0)
                    } else {
                        Err(Error::INVALID_ARGUMENT)
                    }
                );
            }
            let list = bound_list(&mut f, 0);
            let target = f.texture(28, 1, 1, 4);
            let rtv = f.descriptor(target, 2);
            let color = f.ptr(320, rtv);
            f.words(320 + f.width, &[1, 0, 0, 0, 0, 0, 1]);
            f.call(list, 68, &[1, color, 0, 0]).unwrap();
            f.call(list, slot, &[0; 6][..n]).unwrap();
            f.call(list, 69, &[]).unwrap();
            assert_eq!(f.call(list, 9, &[]), Err(Error::INVALID_ARGUMENT));
        }
    }
}

#[test]
fn every_graphics_command_slot_isolated_from_its_neighbor_generation() {
    use super::super::POINTER;
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut f = Fixture::new(width);
        for slot in 11..98 {
            let allocator = f.make(Interface::CommandAllocator12, 9, &[0]);
            let iid = Interface::GraphicsCommandList12_12;
            let list = f.make(iid, 12, &[0, 0, allocator, 0]);
            let count = iid.signature(slot).unwrap().args as usize - 1;
            let args = vec![0; count];
            let sentinel = f.host.store(592, &[0xcd; 32]);
            let result = f.call(list, slot, &args);
            let close = f.call(list, 9, &[]);
            // Each zero argument tuple is intentional. Pointer faults never
            // reach the recorder. Null unbinds, empty batches and dynamic
            // defaults are legal, while invalid state poisons this list only.
            let (record_status, close_status) = match slot {
                15..=19 | 25 | 27 | 51..=54 | 59 | 64 | 84 | 87 | 91..=93 => (Err(POINTER), Ok(0)),
                12..=14 | 31..=34 | 37..=42 | 47..=50 | 68 | 69 | 79 | 86 | 94 => {
                    (Ok(0), Err(Error::INVALID_ARGUMENT))
                }
                56..=58 | 60..=62 | 65..=67 | 70..=76 | 81..=83 | 85 => {
                    (Ok(0), Err(Error::UNSUPPORTED))
                }
                11
                | 20..=24
                | 26
                | 28..=30
                | 35
                | 36
                | 43..=46
                | 55
                | 63
                | 77
                | 78
                | 80
                | 88..=90
                | 95..=97 => (Ok(0), Ok(0)),
                _ => unreachable!(),
            };
            assert_eq!(
                (result, close),
                (record_status, close_status),
                "slot {slot}"
            );
            let diagnostic = record_status
                .err()
                .map(|e| ("ID3D12GraphicsCommandList::Record", e))
                .or_else(|| {
                    close_status
                        .err()
                        .map(|e| ("ID3D12GraphicsCommandList::Close", e))
                });
            assert_eq!(
                f.process.factory.next_diagnostic(),
                diagnostic.map(|(operation, error)| dxgi::Diagnostic {
                    operation,
                    status: error.0
                }),
                "slot {slot}"
            );
            assert_eq!(memory::read::<32>(&f.host, sentinel).unwrap(), [0xcd; 32]);
            if let Err(error) = close_status {
                assert_eq!(f.call(list, 10, &[allocator, 0]), Err(error));
            }
            let fresh = f.make(iid, 12, &[0, 0, allocator, 0]);
            assert_eq!(f.call(fresh, 9, &[]), Ok(0));
            assert!(
                f.gpu.colors.is_empty()
                    && f.gpu.depth.is_empty()
                    && f.gpu.resolved.is_empty()
                    && f.gpu.integers.is_empty()
            );
        }
    }
}

#[test]
fn guest_batch_read_oom_is_deferred_without_publishing_partial_commands() {
    for width in [PointerWidth::Bits32, PointerWidth::Bits64] {
        let mut f = Fixture::new(width);
        let iid = Interface::GraphicsCommandList12_12;
        // Barriers, batch copies, clears and fills have distinct array layouts.
        for slot in [26, 88, 89, 90, 96, 97] {
            let allocator = f.make(Interface::CommandAllocator12, 9, &[0]);
            let list = f.make(iid, 12, &[0, 0, allocator, 0]);
            let ptr = f.host.store(592, &[0xcd; 128]);
            let mut args = vec![ptr; iid.signature(slot).unwrap().args as usize - 1];
            args[0] = 2;
            f.host.read_oom = Some(ptr);
            assert_eq!(f.call(list, slot, &args), Ok(0), "slot {slot}");
            f.host.read_oom = None;
            assert_eq!(f.process.factory.next_diagnostic(), None);
            assert_eq!(
                f.call(list, 9, &[]),
                Err(Error::OUT_OF_MEMORY),
                "slot {slot}"
            );
            assert_eq!(
                f.process.factory.next_diagnostic(),
                Some(dxgi::Diagnostic {
                    operation: "ID3D12GraphicsCommandList::Close",
                    status: Error::OUT_OF_MEMORY.0,
                })
            );
            assert_eq!(memory::read::<128>(&f.host, ptr).unwrap(), [0xcd; 128]);
            assert_eq!(f.call(list, 10, &[allocator, 0]), Err(Error::OUT_OF_MEMORY));
            let clean = f.make(iid, 12, &[0, 0, allocator, 0]);
            assert_eq!(f.call(clean, 9, &[]), Ok(0));
            assert!(
                f.gpu.colors.is_empty()
                    && f.gpu.integers.is_empty()
                    && f.gpu.depth.is_empty()
                    && f.gpu.resolved.is_empty()
            );
        }
    }
}
