use super::{js, modern_shader_bytes};
use ringdx::{
    direct3d::d3d12::{
        self, Devices, HeapType, IndirectOperation, QueueType, ResourceState as S, Transition,
    },
    dxgi::{AdapterDesc, Factory},
    webgpu::Renderer,
};
use wasm_bindgen::JsValue;

include!("nonuniform.rs");
include!("d3d12_handles.rs");
include!("d3d12_inputs.rs");
include!("d3d12_root_inputs.rs");
include!("d3d12_draw_roots.rs");
include!("d3d12_feedback.rs");
include!("d3d12_pixel.rs");
include!("d3d12_mesh.rs");
include!("d3d12_on12.rs");
include!("d3d12_guest.rs");
include!("d3d12_arrays.rs");
include!("d3d12_texture_arrays.rs");
include!("d3d12_preraster.rs");
include!("d3d12_ordered.rs");
include!("d3d12_raster_queries.rs");
include!("d3d12_buffer_target.rs");
include!("d3d12_positions.rs");
include!("d3d12_depth.rs");
include!("d3d12_pass.rs");
include!("d3d12_planes.rs");
include!("d3d12_resolve.rs");
include!("d3d12_tiled.rs");
include!("d3d12_volume.rs");

#[wasm_bindgen::prelude::wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_namespace = console, js_name = info)]
    fn report_d3d12(message: &str);
}

fn stage<E: std::fmt::Debug>(name: &'static str) -> impl FnOnce(E) -> JsValue {
    move |error| JsValue::from_str(&format!("D3D12 {name} failed with {error:?}"))
}

pub async fn run(renderer: &mut Renderer, phase: &js_sys::Function) -> Result<(), JsValue> {
    let adapter = Factory::new(vec![AdapterDesc::new(17)])
        .map_err(js)?
        .enum_adapter(0)
        .map_err(js)?;
    let device = Devices::default()
        .create(1, adapter, renderer)
        .map_err(js)?;
    verify_indirect_inputs(renderer, &device, phase).await?;
    verify_indirect_roots(renderer, phase).await?;
    verify_draw_roots(renderer, phase).await?;
    verify_persistent_copy(renderer, &device, phase).await?;
    nonuniform(renderer, &device)
        .await
        .map_err(stage("nonuniform"))?;
    verify_large_srvs(renderer).await?;
    verify_large_texture_srvs(renderer).await?;
    verify_dxil_handles(renderer, &device).await?;
    for exchange in [
        PixelExchange::Wave,
        PixelExchange::Branch,
        PixelExchange::Loop,
        PixelExchange::Wide,
        PixelExchange::Quad,
        PixelExchange::Mixed,
        PixelExchange::Coverage,
    ] {
        verify_pixel_exchange(renderer, &device, exchange).await?;
    }
    verify_sampler_feedback(renderer).await?;
    verify_mesh_dispatch(renderer).await?;
    verify_typeless_checkout(renderer).await?;
    verify_dxil_control_flow(renderer, &device)
        .await
        .map_err(stage("DXIL control flow"))?;
    verify_preraster(renderer, &device)
        .await
        .map_err(stage("pre-raster UAVs"))?;
    verify_raster_queries(renderer, &device, None).await?;
    verify_ordered(renderer, &device)
        .await
        .map_err(stage("ordered views"))?;
    verify_buffer_target(renderer, &device).await?;
    verify_sample_positions(renderer, &device).await?;
    verify_depth_positions(renderer).await?;
    verify_render_pass(renderer).await?;
    verify_depth_planes(renderer).await?;
    verify_region_resolves(renderer, &device).await?;
    verify_tiles(renderer, &device)
        .await
        .map_err(stage("reserved resources"))?;
    if ringdx::graphics::Renderer::tiled_resources_tier(renderer) >= 3 {
        verify_reserved_volume(renderer, &device)
            .await
            .map_err(stage("reserved volume"))?;
    }
    let before = renderer.statistics().readbacks;
    let inherited = placed_inheritance(renderer, &device)
        .await
        .map_err(stage("placed inheritance"))?;
    if inherited != [255, 0, 255, 255].repeat(32) || renderer.statistics().readbacks != before + 1 {
        return Err(js(format!("D3D12 placed texture inherited {inherited:?}")));
    }
    let before = renderer.statistics().readbacks;
    let words = structured_counts(renderer, &device)
        .await
        .map_err(stage("structured counts"))?;
    if words != [9, 42, 42, 0, 3, 77, 26, 125, 125, u32::MAX]
        || renderer.statistics().readbacks != before + 1
    {
        return Err(js(format!(
            "D3D12 counter at offset 4096 produced {words:?}"
        )));
    }
    let before = renderer.statistics().readbacks;
    let width = if device.feature_level().is_some() {
        16_384
    } else {
        device.texture_limit().min(16_384)
    };
    let sampled = sample_edge(renderer, &device, width, false)
        .await
        .map_err(stage("wide texture"))?;
    if sampled != [32, 32, 192, 255] || renderer.statistics().readbacks != before + 1 {
        return Err(js(format!(
            "D3D12 DXIL sample from {width}x1 produced {sampled:?} with {} reads",
            renderer.statistics().readbacks - before
        )));
    }
    let bc =
        ringdx::graphics::PixelFormat::Compressed(ringdx::graphics::CompressedFormat::Bc1Unorm);
    if device.texture_support(bc).texture_2d {
        let before = renderer.statistics().readbacks;
        let sampled = sample_edge(renderer, &device, 8, true)
            .await
            .map_err(stage("BC1"))?;
        if sampled != [128, 0, 0, 255] || renderer.statistics().readbacks != before + 1 {
            return Err(js(format!(
                "D3D12 partial BC1 upload and sample produced {sampled:?}"
            )));
        }
    }
    let before = renderer.statistics().readbacks;
    let bytes = pitched_copy(renderer, &device)
        .await
        .map_err(stage("pitched copy"))?;
    if bytes != [1, 2, 3, 4, 9, 10, 11, 12, 5, 6, 7, 8, 13, 14, 15, 16]
        || renderer.statistics().readbacks != before + 1
    {
        return Err(js(format!(
            "D3D12 texture copy produced {bytes:?} with {} reads",
            renderer.statistics().readbacks - before
        )));
    }
    let before = renderer.statistics().readbacks;
    let counted = ringdx::graphics::Renderer::supports_counted_occlusion(renderer);
    let words = queries(renderer, &device, counted)
        .await
        .map_err(stage("queries"))?;
    let expected = if counted {
        [1, 64, 0, 9, 0, 9, 0, 1, 256]
    } else {
        report_d3d12("SKIP D3D12 sample counts: binary occlusion only");
        [1, 1, 0, 9, 0, 9, 0, 1, 1]
    };
    if words != expected || renderer.statistics().readbacks != before + 1 {
        return Err(js(format!(
            "D3D12 occlusion and predication produced {words:?}, readbacks {}",
            renderer.statistics().readbacks - before
        )));
    }
    for (shader, origin) in [
        (modern_shader_bytes::compute_fill_shader(), 7),
        (
            include_bytes!("../support/dxil/upload.cs.dxil").to_vec(),
            42,
        ),
    ] {
        let before = renderer.statistics().readbacks;
        let data = compute(renderer, &device, &shader)
            .await
            .map_err(stage("compute"))?;
        let words: Vec<_> = data
            .chunks_exact(4)
            .map(|w| u32::from_le_bytes(w.try_into().unwrap()))
            .collect();
        if words != [origin, origin + 1, origin + 2, origin + 3, 0, 0, 0, 0]
            || renderer.statistics().readbacks != before + 1
        {
            return Err(js(format!(
                "D3D12 counted dispatch produced {words:?}, readbacks {}",
                renderer.statistics().readbacks - before
            )));
        }
    }
    for (indexed, path) in [
        (false, RasterPath::Dxbc),
        (true, RasterPath::Dxbc),
        (true, RasterPath::Dxil),
        (false, RasterPath::PlacedUav),
        (false, RasterPath::Geometry),
        (true, RasterPath::Geometry),
        (false, RasterPath::Tessellation),
        (true, RasterPath::Tessellation),
        (false, RasterPath::WaveVertex),
        (false, RasterPath::WaveAtomic),
        (false, RasterPath::WaveVertexAtomic),
        (false, RasterPath::WaveGeometryAtomic),
        (false, RasterPath::WaveTessellationAtomic),
        (false, RasterPath::WaveGeometry),
        (false, RasterPath::WaveTessellation),
    ] {
        if path.waves() && !device.supports_pixel_waves() {
            continue;
        }
        let before = renderer.statistics().readbacks;
        let pixels = raster(renderer, &device, indexed, path)
            .await
            .map_err(|e| js(format!("D3D12 raster {path:?} failed with {e:?}")))?;
        if path.placed_uav() {
            let expected = if matches!(path, RasterPath::WaveVertexAtomic) {
                // The three active vertices publish sum(vertex + 1), then
                // reduce the three old values returned by their atomics.
                [6, 6, 6, 3, 3, 3, 0, 0]
            } else if matches!(path, RasterPath::WaveGeometryAtomic) {
                [3, 3, 2, 2, 0, 0, 0, 0]
            } else if matches!(path, RasterPath::WaveTessellationAtomic) {
                // A control point per patch and its first domain corner.
                [2, 2, 2, 2, 0, 0, 0, 0]
            } else if matches!(path, RasterPath::WaveAtomic) {
                // One sample touches each first-row pixel, and the pixel
                // wave reads back the pre-add values before publishing VS blue.
                let mut words = [1; 8];
                words[4..].fill(0.5f32.to_bits());
                words
            } else {
                let mut words = [0; 8];
                words[..4].fill(1f32.to_bits());
                words
            };
            if pixels != bytemuck::cast_slice::<u32, u8>(&expected)
                || renderer.statistics().readbacks != before + 1
            {
                return Err(js(format!("D3D12 {path:?} UAV words {pixels:?}")));
            }
            continue;
        }
        let expected = |i: usize| {
            if i % 8 < 4 {
                match path {
                    RasterPath::Dxbc => [0, 255, 0, 255],
                    RasterPath::Dxil
                    | RasterPath::PlacedUav
                    | RasterPath::WaveAtomic
                    | RasterPath::WaveGeometryAtomic
                    | RasterPath::WaveTessellationAtomic
                    | RasterPath::WaveVertexAtomic => [128, 64, 255, 255],
                    RasterPath::Geometry | RasterPath::WaveGeometry => [128, 64, 64, 255],
                    RasterPath::Tessellation | RasterPath::WaveTessellation => [64, 64, 128, 255],
                    RasterPath::WaveVertex => [128, 64, 128, 255],
                }
            } else {
                [0, 0, 0, 255]
            }
        };
        if pixels.len() != 8 * 8 * 4
            || !pixels
                .chunks_exact(4)
                .enumerate()
                .all(|(i, p)| p == expected(i))
            || renderer.statistics().readbacks != before + 1
        {
            return Err(js(format!(
                "D3D12 counted raster indexed={indexed} path={path:?} returned {pixels:?}, readbacks {}",
                renderer.statistics().readbacks - before
            )));
        }
    }
    Ok(())
}

#[derive(Default)]
struct Readback(std::cell::RefCell<[u8; 32]>);

impl d3d12::BufferLease for Readback {
    fn read(&self, _: u32, _: &mut [u8]) -> d3d12::Result<()> {
        Err(d3d12::Error::INVALID_CALL)
    }

    fn write(&self, offset: u32, bytes: &[u8]) -> d3d12::Result<()> {
        self.0.borrow_mut()[offset as usize..][..bytes.len()].copy_from_slice(bytes);
        Ok(())
    }
}

const DXIL_COMPUTE: &[&[u8]] = &[
    include_bytes!("../support/dxil/choose.cs.dxil"),
    include_bytes!("../support/dxil/branch.cs.dxil"),
    include_bytes!("../support/dxil/switch.cs.dxil"),
    include_bytes!("../support/dxil/switch_phi.cs.dxil"),
    include_bytes!("../support/dxil/switch_wave.cs.dxil"),
    include_bytes!("../support/dxil/loop.cs.dxil"),
    include_bytes!("../support/dxil/branch_loop.cs.dxil"),
    include_bytes!("../support/dxil/wave_branch_loop.cs.dxil"),
    include_bytes!("../support/dxil/wave_branch_loop_latches.cs.dxil"),
    include_bytes!("../support/dxil/sentinel.cs.dxil"),
    include_bytes!("../support/dxil/nested_exit.cs.dxil"),
    include_bytes!("../support/dxil/nested_wave.cs.dxil"),
    include_bytes!("../support/dxil/break.cs.dxil"),
    include_bytes!("../support/dxil/break_wave.cs.dxil"),
    include_bytes!("../support/dxil/math.cs.dxil"),
    include_bytes!("../support/dxil/bits.cs.dxil"),
    include_bytes!("../support/dxil/division.cs.dxil"),
    include_bytes!("../support/dxil/atomic.cs.dxil"),
    include_bytes!("../support/dxil/vector.cs.dxil"),
    include_bytes!("../support/dxil/pairs.cs.dxil"),
    include_bytes!("../support/dxil/swizzle.cs.dxil"),
    DXIL_WIDE_BUFFER,
    DXIL_INDEXED_CB,
    include_bytes!("../support/dxil/wide_bits.cs.dxil"),
    include_bytes!("../support/dxil/wide.cs.dxil"),
    include_bytes!("../support/dxil/wide_div.cs.dxil"),
    include_bytes!("../support/dxil/wide_loop.cs.dxil"),
    include_bytes!("../support/dxil/wide_loop_latches.cs.dxil"),
    include_bytes!("../support/dxil/wave.cs.dxil"),
    include_bytes!("../support/dxil/predicate.cs.dxil"),
    include_bytes!("../support/dxil/partial.cs.dxil"),
    include_bytes!("../support/dxil/rejoin.cs.dxil"),
    include_bytes!("../support/dxil/masked.cs.dxil"),
    include_bytes!("../support/dxil/nested.cs.dxil"),
    include_bytes!("../support/dxil/wave_loop.cs.dxil"),
    include_bytes!("../support/dxil/wave_exit.cs.dxil"),
    include_bytes!("../support/dxil/dimensions.cs.dxil"),
    include_bytes!("../support/dxil/shared.cs.dxil"),
    include_bytes!("../support/dxil/shared_float.cs.dxil"),
    include_bytes!("../support/dxil/shared_wave.cs.dxil"),
    include_bytes!("../support/dxil/classify.cs.dxil"),
    include_bytes!("../support/dxil/wide_convert.cs.dxil"),
    include_bytes!("../support/dxil/quad.cs.dxil"),
    include_bytes!("../support/dxil/quad_grid.cs.dxil"),
    include_bytes!("../support/dxil/wave64.cs.dxil"),
    include_bytes!("../support/dxil/wave64_masked.cs.dxil"),
    include_bytes!("../support/dxil/wave64_equal.cs.dxil"),
    include_bytes!("../support/dxil/wave64_bits.cs.dxil"),
    include_bytes!("../support/dxil/transcendentals.cs.dxil"),
    include_bytes!("../support/dxil/local.cs.dxil"),
    include_bytes!("../support/dxil/local64.cs.dxil"),
    include_bytes!("../support/dxil/shared64.cs.dxil"),
    include_bytes!("../support/dxil/lookup.cs.dxil"),
    include_bytes!("../support/dxil/lookup64.cs.dxil"),
    UNORDERED,
    include_bytes!("../support/dxil/msad.cs.dxil"),
    include_bytes!("../support/dxil/minimum.cs.dxil"),
    include_bytes!("../support/dxil/short.cs.dxil"),
    include_bytes!("../support/dxil/minwave.cs.dxil"),
    include_bytes!("../support/dxil/minshared.cs.dxil"),
    include_bytes!("../support/dxil/minarrays.cs.dxil"),
    include_bytes!("../support/dxil/paired_ops.cs.dxil"),
    include_bytes!("../support/dxil/return_wave.cs.dxil"),
    include_bytes!("../support/dxil/early_ret.cs.dxil"),
    DXIL_LINEAR_CB,
];
// DXC -T cs_6_0 -Gis. Negated comparisons become fcmp ule and ugt.
const UNORDERED: &[u8] = include_bytes!("../support/dxil/unordered.cs.dxil");
const FLOAT_PAIRS: [f32; 8] = [
    f32::NAN,
    -0.,
    1.,
    f32::NEG_INFINITY,
    f32::INFINITY,
    -2.,
    0.,
    1.,
];
const DXIL_WIDE_BUFFER: &[u8] = include_bytes!("../support/dxil/wide_buffer.cs.dxil");
const DXIL_LINEAR_CB: &[u8] = include_bytes!("../support/dxil/linear_cb.cs.dxil");
const DXIL_INDEXED_CB: &[u8] = include_bytes!("../support/dxil/indexed_cb.cs.dxil");
const WIDE_FACTORS: [[u64; 2]; 4] = [
    [u64::MAX, 0x7fff_ffff_0000_0003],
    [0x8000_0000_0000_0043, 7],
    [0x101_0101, 0x1_ffff_ffff],
    [0x1234_5678_abcd_ef01, u64::MAX - 6],
];
const DXIL_TYPED_BUFFER: &[u8] = include_bytes!("../support/dxil/typed_buffer.cs.dxil");
const DXIL_BUFFER_TESTS: usize = DXIL_COMPUTE.len() + 1;
const DXIL_WAVE_OFFSET: u32 = DXIL_BUFFER_TESTS as u32 * 32;
const DXIL_TEXTURE_OFFSET: u32 = (DXIL_WAVE_OFFSET + 128).next_multiple_of(256);
const DXIL_RESULT_SIZE: u32 = DXIL_TEXTURE_OFFSET + 32;

fn nested_wave_sums(input: [u32; 8]) -> [u32; 8] {
    let mut sums = [0; 8];
    let mut outer = [true; 8];
    for i in 0..3 {
        let mut values = input;
        values.rotate_left(i);
        for lane in 0..8 {
            outer[lane] &= values[lane] != 9;
        }
        let mut inner = outer;
        for j in 0..3 {
            let mut total = 0;
            for lane in 0..8 {
                let v = input[(lane + j) & 7];
                inner[lane] &= j < (values[lane] & 3) as usize && v != 11;
                if inner[lane] {
                    total += v;
                }
            }
            for lane in 0..8 {
                if inner[lane] {
                    sums[lane] += total;
                }
            }
        }
        // A zero-trip or retired inner lane rejoins the outer exchange.
        let total: u32 = values
            .into_iter()
            .zip(outer)
            .filter_map(|(v, active)| active.then_some(v))
            .sum();
        for lane in 0..8 {
            if outer[lane] {
                sums[lane] += total;
            }
        }
    }
    sums
}

async fn verify_dxil_control_flow(
    renderer: &mut Renderer,
    device: &d3d12::Device,
) -> Result<(), JsValue> {
    let before = renderer.statistics().readbacks;
    let input = [3u32, 11, 8, 12, 9, 7, 4, 19];
    let bytes = dispatch_dxil_control_flow(renderer, device, &input)
        .await
        .map_err(js)?;
    let mut expected = Vec::new();
    for &x in &input {
        expected.push(if x < 8 { x * 3 / 2 } else { x >> 1 });
    }
    let joined: [u32; 8] = std::array::from_fn(|i| {
        let x = input[i];
        if x >= 9 { x + input[7 - i] } else { x * 3 + 2 }
    });
    for (i, &value) in joined.iter().enumerate() {
        expected.push(value ^ if i < 4 { 11 } else { 19 });
    }
    for (i, x) in input.into_iter().enumerate() {
        expected.push(match x {
            3 => x * 2 + i as u32,
            8 | 12 => x * 3 - i as u32,
            11 => input[7 - i],
            19 => x ^ i as u32,
            _ => 100 + x,
        });
    }
    for (i, x) in input.into_iter().enumerate() {
        expected.push(match x {
            3 | 8 => 42,
            7 | 12 => x + i as u32,
            19 => input[7 - i],
            _ => 9,
        });
    }
    let mut prefix = 0;
    for x in input {
        let sum = match x {
            3 | 11 => 3 + 11,
            7 | 12 | 19 => {
                let result = 19 + prefix;
                prefix += x;
                result
            }
            _ => 2 + 4 + 6, // indices of lanes in the default arm
        };
        expected.push(sum + 8);
    }
    for i in 0..8 {
        expected.push(input[..i].iter().sum());
    }
    for i in 0..8 {
        let (mut a, mut b) = (7, 11);
        for j in 0..i {
            (a, b) = (
                b,
                if input[j] & 1 != 0 {
                    a + input[i - j] * 3
                } else {
                    a ^ j as u32
                },
            );
        }
        expected.push(a * 17 + b);
    }
    for i in 0..8 {
        let mut sum = 0;
        for j in 0..i {
            for lane in j + 1..8 {
                if (lane + j) % 2 == (i + j) % 2 {
                    sum += if (i + j) % 2 == 1 {
                        input[lane - j]
                    } else {
                        u32::from(input[lane] > 7)
                    };
                }
            }
        }
        expected.push(sum);
    }
    // The multi-latch shader has the same lane results with separate
    // incoming phi edges for odd and even iterations.
    expected.extend_from_within(expected.len() - 8..);
    for lane in 0..8 {
        let mut value = 0u32;
        for &v in input.iter().cycle().skip(lane).take(8) {
            if v == 9 {
                break;
            }
            value = value * 3 + v;
        }
        expected.push(value);
    }
    for lane in 0..8 {
        let mut sum = 0;
        for i in 0..(input[lane] & 7) {
            let x = input[(lane + i as usize) & 7];
            if x == 9 {
                break;
            }
            for j in 0..(x & 3) {
                let v = input[(lane + j as usize) & 7];
                if v == 11 {
                    break;
                }
                sum = sum * 3 + v;
            }
            sum += i;
        }
        expected.push(sum);
    }
    expected.extend(nested_wave_sums(input));
    // A lane seeing 11 leaves before the exchange. A lane seeing 9
    // contributes once more, then retires before the loop increment.
    let limits = input.map(|x| x & 7);
    let mut sums = [0u32; 8];
    let mut waves = [0u32; 8];
    let mut live = [true; 8];
    for j in 0..7 {
        let mut total = 0;
        for i in 0..8 {
            live[i] &= j < limits[i] as usize;
            if !live[i] {
                continue;
            }
            let x = input[(j + i) & 7];
            if x == 11 {
                sums[i] += 200;
                waves[i] += 200;
                live[i] = false;
            } else {
                total += x;
            }
        }
        for i in 0..8 {
            if live[i] {
                let x = input[(j + i) & 7];
                live[i] = x != 9;
                let tail = if live[i] { 4 } else { 0 };
                sums[i] += x + tail;
                waves[i] += total + tail;
            }
        }
    }
    expected.extend(sums.into_iter().zip(limits).map(|(s, n)| s + n));
    let count = limits.iter().filter(|&&n| n != 0).count() as u32;
    expected.extend(waves.map(|s| s + count));
    for &x in &input {
        let f = x as f32 / 4.;
        let b = ((x as f32).sqrt() * 16.).round_ties_even();
        let c = (f - 2.25).abs() * f.floor() + b * f.ceil();
        expected.push(((c + f.fract()) * 4.) as u32);
    }
    for &x in &input {
        expected.push(
            x.clamp(6, 13).reverse_bits()
                ^ (x.ilog2() << 12)
                ^ (x.trailing_zeros() << 8)
                ^ (x.count_ones() << 4)
                ^ ((x * 23) % x.max(6)),
        );
    }
    for (i, &x) in input.iter().enumerate() {
        let n = (x as i32 - 10) * 13;
        let d = i as i32 * 2 - 7;
        expected.push((n / d) as u32 ^ (((n % d) as u32) << 8) ^ (x / (i as u32 + 1)));
    }
    for (i, &x) in input.iter().enumerate() {
        let previous_lane = (i as u32 + 7) & 7;
        expected.push(x + previous_lane + 7);
    }
    for v in input.chunks_exact(4) {
        expected.extend([v[3] + 10, v[2] + 20, v[1] + 30, v[0] + 40]);
    }
    for v in input.chunks_exact(2) {
        expected.extend([v[0] ^ v[1], v[1] * 3]);
    }
    for v in input.chunks_exact(4) {
        expected.extend([v[3], v[1], v[3], v[1]]);
    }
    for pair in input.chunks_exact(2) {
        let n = u64::from(pair[0]) | (u64::from(pair[1]) << 32);
        let [a, b] = WIDE_FACTORS[(n & 3) as usize];
        let r = n
            .wrapping_mul(a)
            .wrapping_add(b)
            .wrapping_mul(b)
            .wrapping_sub(n);
        expected.extend([r as u32, (r >> 32) as u32]);
    }
    // The low bit selects b3 or b4 and the next two select the row.
    // Each of the eight combinations has a distinct hash of the four input words.
    for i in 0..8 {
        let index = (i ^ input[0]) as usize & 7;
        let pair = WIDE_FACTORS[index >> 1];
        let a = pair[index & 1];
        let b = pair[(index & 1) ^ 1];
        expected.push(
            a as u32
                ^ ((a >> 32) as u32).wrapping_mul(3)
                ^ (b as u32).wrapping_mul(5)
                ^ ((b >> 32) as u32).wrapping_mul(7),
        );
    }
    for (i, &word) in input.iter().enumerate() {
        let n = if i == 1 {
            0
        } else {
            u64::from(word ^ 3) << (9 * i)
        };
        let x = if i == 6 {
            !(n as i64)
        } else {
            (n as i64).wrapping_sub(i as i64)
        };
        let r = n.reverse_bits();
        let mix = x.clamp(-6, 1 << 44) as u64 ^ r.max(n).min(i64::MAX as u64);
        let high = |value: u64| value.checked_ilog2().unwrap_or(u32::MAX);
        let mut hash = (r as u32).wrapping_add(((r >> 32) as u32).wrapping_mul(11));
        for field in [
            n.count_ones(),
            high(n),
            if n == 0 { u32::MAX } else { n.trailing_zeros() },
            high((x ^ (x >> 63)) as u64),
            mix as u32,
            (mix >> 32) as u32,
        ] {
            hash = hash.wrapping_mul(31).wrapping_add(field);
        }
        expected.push(hash);
    }
    for i in 0..4 {
        let x = (u64::from(input[i]) << 32) | u64::from(!input[i + 4]);
        let offset = i64::from(input[i]) - 10;
        let y = x
            .wrapping_add_signed(offset)
            .wrapping_mul(0x1234_5678_abcd_ef01);
        let shift = (input[i] * 7 + 8 + i as u32 * 32) & 63;
        let z = (y >> shift) ^ (x << shift) ^ ((y as i64) >> shift) as u64;
        let r = if (y as i64) < offset {
            z.wrapping_sub(x)
        } else {
            z.wrapping_add(x)
        };
        expected.extend([r as u32, (r >> 32) as u32]);
    }
    for i in 0..4 {
        let x = (u64::from(input[i]) << 60) | u64::from(input[i + 4] * 17);
        let y = i64::from(input[i]) - 9;
        let z = (u64::from(input[i + 4]) << 34) + 3;
        let r = (x / z) ^ (x % z) ^ ((x as i64) / y) as u64 ^ ((x as i64) % y) as u64;
        expected.extend([r as u32, (r >> 32) as u32]);
    }
    let (mut a, mut b) = (1u64 << 63, 0x1_ffff_ffffu64);
    for &x in &input[..4] {
        let r = a ^ b;
        expected.extend([r as u32, (r >> 32) as u32]);
        (a, b) = (b, a.wrapping_add(b.wrapping_mul(u64::from(x))));
    }
    expected.extend_from_within(expected.len() - 8..);
    for base in [0, 32u32] {
        let wave = std::array::from_fn::<_, 32, _>(|i| input[i % 8] + base + i as u32);
        let sum = wave.iter().sum::<u32>();
        let min = wave.iter().min().unwrap();
        let count = wave.iter().filter(|&&x| x > 15).count() as u32;
        let ballot = wave
            .iter()
            .enumerate()
            .fold(0u32, |mask, (i, x)| mask | ((x & 1) << i));
        let vote = if wave.iter().any(|&x| x < 20) { 107 } else { 9 };
        for i in [0, 8, 16, 24] {
            let prefix = wave[..i].iter().sum::<u32>();
            expected.push(
                (sum + prefix * 3 + wave[31 - i] + wave[0] * 5 + 32 + min * 11 + count * 7 + vote)
                    ^ ballot,
            );
        }
    }
    for &x in &input {
        expected.push(u32::from(x > 8) ^ (u32::from(x < 8) << 16));
    }
    let tail = std::array::from_fn::<_, 8, _>(|i| input[i] + 32 + i as u32);
    let xor = tail.iter().fold(0, |a, x| a ^ x);
    let sum = tail.iter().sum::<u32>();
    for i in 0..8 {
        let prefix = tail[..i].iter().filter(|&&x| x >= 45).count() as u32;
        let flags = 3 | ((i == 0) as u32) << 2;
        expected.push(prefix + (xor << 4) + (sum << 10) + (8 << 16) + (flags << 24));
    }
    let total = joined.iter().sum::<u32>();
    for i in 0..8 {
        expected.push(total ^ joined[..i].iter().sum::<u32>());
    }
    let small: Vec<_> = (0..8).filter(|&i| input[i] < 9).collect();
    let mask = small.iter().fold(0u32, |bits, &i| bits | (1 << i));
    let sum: u32 = small.iter().map(|&i| input[7 - i]).sum();
    let product: u32 = input.iter().filter(|&&x| x >= 9).product();
    for i in 0..8 {
        if input[i] < 9 {
            let prefix: u32 = small
                .iter()
                .filter(|&&j| j < i)
                .map(|&j| input[7 - j])
                .sum();
            expected.push(sum + prefix * 128 + (input[7 - small[0]] << 14) + (mask << 20));
        } else {
            let flags = 2 + u32::from(i == 1);
            expected.push(product + (input[3] << 16) + (flags << 24));
        }
    }
    // The first wave skips all nested exchanges. In the second wave the
    // inner branch reads the reversed inputs of lanes 1, 3, 4 and 7.
    let high: Vec<_> = (0..8)
        .filter(|&i| input[i] > 8)
        .map(|i| input[7 - i])
        .collect();
    let base = high.iter().min().unwrap() + high.iter().max().unwrap() * 32;
    let inner: Vec<_> = high.into_iter().filter(|&x| x < 10).collect();
    let mut prefix = 1;
    let mut joined = input;
    for (i, y) in joined.iter_mut().enumerate() {
        if input[i] > 8 {
            *y = base;
            if input[7 - i] < 10 {
                *y += (inner[0] << 10) + ((inner.len() as u32) << 16);
            }
        } else {
            *y += prefix;
            prefix *= input[i];
        }
    }
    let changed = joined.iter().zip(&input).filter(|(a, b)| a != b).count() as u32;
    expected.extend(joined.map(|x| x + (changed << 24)));
    // Lane i runs i iterations. At step j only lanes j+1..7 contribute.
    let mut cumulative = 0;
    for i in 0..8 {
        expected.push(cumulative);
        cumulative += input[1..8 - i].iter().sum::<u32>();
    }
    // The first wave finishes after two iterations. The second exits
    // lane by lane, then all its lanes contribute their final value.
    let last: [u32; 8] = std::array::from_fn(|i| {
        let step = i & 3;
        input
            .iter()
            .enumerate()
            .filter(|(j, _)| j & 3 >= step)
            .map(|(_, &x)| x + step as u32)
            .sum()
    });
    let total = last.iter().sum::<u32>();
    expected.extend(last.map(|x| x + (total << 12)));
    let dimensions = u32::from_le_bytes([8, 4, 8, 4]);
    expected.extend(input.iter().rev().map(|x| dimensions ^ x));
    let cache = std::array::from_fn::<_, 64, _>(|i| input[i % 8] + i as u32);
    let sum = cache.iter().sum::<u32>();
    expected.extend(cache[1..=8].iter().map(|x| sum + x + cache[63]));
    expected.extend(input.iter().rev().map(|x| 2 * x));
    let initial_sum = input.iter().sum::<u32>();
    expected.extend(input.map(|x| initial_sum + if x == 11 { 77 } else { x }));
    // Each lane stores half(x - 10), classification bits, and the result
    // of an exact half-to-float round trip. Both signs share a class.
    let classes = [4u32, 4, 2, 2, 4, 4, 1, 1];
    for (x, class) in input.into_iter().zip(classes) {
        let bits = half::f16::from_f32(x as f32 - 10.).to_bits();
        expected.push(u32::from(bits) | (class << 16) | (1 << 24));
    }
    for (i, x) in input.into_iter().enumerate() {
        let high = match i {
            0 => 0,
            1 | 2 => 0x0100_0001,
            3 => 0x8000_0001,
            _ => x,
        };
        let low = if i == 1 { 0 } else { x * 257 };
        let f = (u64::from(high) << 32 | u64::from(low)) as f32;
        let g = ((i64::from(x) - 10) * 0x1_0000_0101) as f32;
        let (u, s) = (f as u64, g as i64);
        let words = [
            f.to_bits(),
            g.to_bits(),
            u as u32,
            (u >> 32) as u32,
            s as u32,
            (s >> 32) as u32,
        ];
        expected.push(
            words
                .into_iter()
                .fold(0u32, |acc, word| acc.wrapping_mul(31).wrapping_add(word)),
        );
    }
    // Identical quad exchange on an 8x1 row and a 4x2 grid. The latter
    // also records WaveGetLaneIndex, which differs from SV_GroupIndex.
    for stride in [2, 4] {
        for i in 0..8 {
            let lane = if stride == 4 {
                [0, 1, 4, 5, 2, 3, 6, 7][i]
            } else {
                0
            };
            expected.push(
                input[i ^ 1]
                    ^ (input[i ^ stride] << 4)
                    ^ (input[i ^ stride ^ 1] << 8)
                    ^ (input[(i & !1) | stride] << 12)
                    ^ (lane << 20),
            );
        }
    }
    let wide: [u64; 8] =
        std::array::from_fn(|i| (u64::from(input[i]) << 32) | u64::from(u32::MAX - i as u32));
    let total = wide.iter().copied().fold(0u64, u64::wrapping_add);
    let mut prefix = 0u64;
    for i in 0..8 {
        let result = wide[7 - i] ^ wide[i ^ 1] ^ total ^ prefix;
        expected.push((result ^ (result >> 32)) as u32);
        prefix = prefix.wrapping_add(wide[i]);
    }
    let signed = wide.map(|v| (v as i64).wrapping_sub(10i64 << 32));
    let negatives = signed.into_iter().filter(|v| *v < 0);
    let low = negatives.clone().max().unwrap()
        ^ negatives.clone().min().unwrap()
        ^ negatives.fold(1, i64::wrapping_mul);
    let positives = signed.into_iter().filter(|v| *v >= 0);
    let high = positives.clone().next().unwrap() ^ positives.fold(0, i64::wrapping_add);
    let mut product = 1i64;
    for value in signed {
        let result = if value < 0 {
            low
        } else {
            let result = high ^ product;
            product = product.wrapping_mul(value);
            result
        };
        expected.push(
            (result as u32)
                .wrapping_mul(31)
                .wrapping_add((result >> 32) as u32),
        );
    }
    // Only the upper word differs before broadcasting the first lane.
    expected.extend([2; 8]);
    let xor = wide.into_iter().fold(0, |a, b| a ^ b);
    let and = wide.into_iter().fold(u64::MAX, |a, b| a & b);
    let or = wide.into_iter().fold(0, |a, b| a | b);
    let bits = xor ^ and ^ or;
    expected.extend([(bits as u32).wrapping_add(((bits >> 32) as u32).wrapping_mul(31)); 8]);
    for v in input {
        // Keep all results away from quantization boundaries across GPU math libraries.
        let x = (v as f32 - 10.) * (5. / 64.);
        let functions = [
            x.tan(),
            x.acos(),
            x.asin(),
            x.atan(),
            x.cosh(),
            x.sinh(),
            x.tanh(),
        ];
        expected.push(functions.into_iter().rev().fold(0, |acc, value| {
            (acc << 4) | ((4. * value).round_ties_even() + 5.) as u32
        }));
    }
    for (i, x) in input.into_iter().enumerate() {
        let i = i as u32;
        let a = (x + 2) & 7;
        let b = (i + 1) & 7;
        expected
            .push(x + a * 7 + 31 * u32::from(a == i) + x * b + 10 * u32::from(b == ((x + i) & 7)));
    }
    for (i, x) in input.into_iter().enumerate() {
        let j = (x + 2) & 7;
        let mut v = (u64::from(x + j) << 32) | u64::from(u32::MAX - j);
        if i as u32 == j {
            v += u64::from(x);
        }
        expected.push(v as u32 ^ ((v >> 32) as u32 * 31));
    }
    let cell = |i: usize| (u64::from(input[i]) << 32) | u64::from(u32::MAX - i as u32);
    for i in 0..8 {
        let v = cell(7 - i) + cell(5) - u64::from(input[0]);
        expected.push(v as u32 ^ ((v >> 32) as u32 * 31));
    }
    for (i, x) in input.into_iter().enumerate() {
        let a = [29, 3, 17, 13, u32::MAX - 2, 7, 31, 43];
        expected.push(a[(i + x as usize) & 7] ^ [2, 5, 11, 16][i & 3]);
    }
    let table = [
        0x8000_0000_0000_0000u64,
        0x8000_0000_ffff_ffff,
        0,
        u64::MAX,
        0xffff_ffff_0000_0000,
        i64::MAX as u64,
        0x0000_0001_0000_0003,
        0x0000_0001_ffff_ffff,
    ];
    for (i, &a) in table.iter().enumerate() {
        let b = table[input[i] as usize & 7];
        let h = a as u32 ^ ((a >> 32) as u32).wrapping_mul(31);
        let h = h
            .wrapping_mul(3)
            .wrapping_add(u32::from((a as i64) < b as i64));
        let h = h.wrapping_mul(3).wrapping_add(u32::from(a >= b));
        expected.push(h ^ [13, 29, 43, 67][i & 3]);
    }
    for (a, b) in FLOAT_PAIRS.into_iter().zip(FLOAT_PAIRS.into_iter().rev()) {
        use std::cmp::Ordering;
        expected.push(match a.partial_cmp(&b) {
            None => 15,
            Some(Ordering::Equal) => 1,
            Some(Ordering::Greater) => 6,
            Some(Ordering::Less) => 5,
        });
    }
    for (i, x) in input.into_iter().enumerate() {
        // Byte windows form a single little-endian stream across the two source words.
        let reference = (x * 0x400490).to_le_bytes();
        let bytes = [input[7 - i] * 0x8159003, x * 0x61207fb].map(u32::to_le_bytes);
        let mut sums = [i as u32, 2, 3, 4];
        for (sum, window) in sums.iter_mut().zip(bytes.as_flattened().windows(4)) {
            for (a, b) in reference.into_iter().zip(window) {
                if a != 0 {
                    *sum += u32::from(a.abs_diff(*b));
                }
            }
        }
        expected.push(sums[0] + sums[1] * 7 + sums[2] * 17 + sums[3] * 31);
    }
    for (i, x) in input.into_iter().enumerate() {
        let y = input[7 - i] as i32 - 11;
        let z = (x as f32 * 0.5 + y as f32).clamp(0., 1.);
        expected.push(z.to_bits() ^ ((x * 10).wrapping_add(y as u32) & 0xffff));
    }
    for (i, x) in input.into_iter().enumerate() {
        let mut a = x as i32 - 9;
        let b = input[7 - i] as i32 - 5;
        for j in 0..x {
            a = (a - j as i32).max(-123);
        }
        let product = a * b;
        expected.push(((product >> 1) + 5) as u32 ^ (product as u16 as u32) ^ u32::from(a < b));
    }
    let signed = input.map(|v| v as i32 - 11);
    let sum = signed.iter().sum::<i32>() as f32 * 0.5;
    expected.extend([sum.to_bits() ^ signed.into_iter().min().unwrap() as u32; 8]);
    expected.extend(input.into_iter().rev().map(|x| x.wrapping_sub(11)));
    for (i, x) in input.into_iter().enumerate() {
        let r = (x % 4) as usize;
        let offset = [-1, 3, -8, 11][r];
        let a = input[r + i % 4] as i32 + offset;
        let product = a as f32 * [0.25, -1.5, 2., 4.5][r];
        expected.push(product.to_bits() ^ offset as u32);
    }
    for x in input {
        let a = x.wrapping_mul(601_782_312);
        let signed = i64::from(a as i32) * -101;
        let unsigned = u64::from(a) * u64::from(-101i32 as u32);
        let s = (signed >> 32) as u32 ^ signed as u32;
        let u = ((unsigned >> 32) as u32).wrapping_add(unsigned as u32);
        let (sum, carry) = a.overflowing_add(0x8000_0000);
        let (diff, borrow) = 0x5000_0000u32.overflowing_sub(a);
        let b = diff.wrapping_sub(u32::from(borrow));
        let c = sum ^ u32::from(carry);
        // Doubling 1.x increments only the exponent in the half word.
        let casts = (0x3f80_0000 | x) ^ (0x4000 | x);
        expected.push((s ^ u).wrapping_add(b ^ c) ^ (a / 31) ^ (a % 31) ^ casts);
    }
    // Compare DXC's merged return with an equivalent direct ret in the loop.
    let mut sums = [0; 8];
    let mut alive = input.map(|x| x >= 5);
    let mut returned = input;
    for j in 0..4 {
        let mut participants = [false; 8];
        let mut total = 0;
        for (i, x) in input.into_iter().enumerate() {
            if alive[i] && x == j + 7 {
                returned[i] = sums[i] + j;
                alive[i] = false;
            }
            if alive[i] && (x + j) % 3 != 2 {
                participants[i] = true;
                total += x;
            }
        }
        for i in 0..8 {
            if participants[i] {
                sums[i] += total;
            }
        }
    }
    let count = alive.iter().filter(|v| **v).count() as u32;
    for i in 0..8 {
        if alive[i] {
            returned[i] = sums[i] + count;
        }
    }
    expected.extend(returned);
    expected.extend(returned);
    let cb: &[u8] = bytemuck::cast_slice(&WIDE_FACTORS);
    let read = |offset: usize| u32::from_le_bytes(cb[offset..offset + 4].try_into().unwrap());
    for (i, x) in input.into_iter().enumerate() {
        expected.push((read(4 * i).wrapping_add(x) ^ read(4 * i + 4)).wrapping_add(read(i)));
    }
    for (i, pair) in input.chunks_exact(2).rev().enumerate() {
        expected.extend([pair[1] + 4, pair[0] + 2 * i as u32]);
    }
    // Only odd lanes enter WaveActiveSum. Inactive lanes retain their input.
    let active: u32 = (1..=32).filter(|v| v % 2 == 0).sum();
    let wave = std::array::from_fn::<_, 32, _>(|i| if i % 2 == 0 { i as u32 + 1 } else { active });
    let (scalars, texture) = bytes.split_at(DXIL_TEXTURE_OFFSET as usize);
    let start = DXIL_WAVE_OFFSET as usize;
    if &scalars[start..start + 128] != bytemuck::cast_slice::<u32, u8>(&wave) {
        return Err(js(format!(
            "Divergent wave words {:?}",
            &scalars[start..start + 128]
        )));
    }
    // SRV width, height and mip count, followed by the UAV dimensions.
    let shape = 8 + (1 << 4) + (1 << 8) + (8 << 12) + (1 << 16);
    let typed = std::array::from_fn::<_, 8, _>(|i| input[i] + i as u32 + shape);
    if expected.len() != DXIL_BUFFER_TESTS * 8
        || &scalars[..expected.len() * 4] != bytemuck::cast_slice::<u32, u8>(&expected)
        || texture != bytemuck::cast_slice::<u32, u8>(&typed)
        || renderer.statistics().readbacks != before + 1
    {
        return Err(js(format!(
            "DXIL flow, arithmetic and typed access produced {bytes:?}"
        )));
    }
    Ok(())
}

async fn dispatch_dxil_control_flow(
    renderer: &mut Renderer,
    device: &d3d12::Device,
    input: &[u32; 8],
) -> d3d12::Result<std::rc::Rc<[u8]>> {
    let upload = device.create_buffer(HeapType::Upload, 32, S::GENERIC_READ)?;
    upload.write(0, bytemuck::cast_slice(input))?;
    let source = device.create_buffer(HeapType::Default, 32, S::COMMON)?;
    let result = device.create_buffer(HeapType::Readback, DXIL_RESULT_SIZE, S::COPY_DEST)?;
    let allocator = device.create_command_allocator(QueueType::Compute)?;
    let mut list = device.create_command_list(0, &allocator)?;
    list.copy_buffer_region(&source, 0, &upload, 0, 32);
    list.transition_buffer(
        &source,
        S::COPY_DEST,
        S::NON_PIXEL_SHADER_RESOURCE,
        Transition::Full,
    );
    let shaders = DXIL_COMPUTE.iter().map(|&code| (code, None)).chain([(
        DXIL_TYPED_BUFFER,
        Some(ringdx::graphics::TypedFormat::Rg32Uint),
    )]);
    for (i, (shader, format)) in shaders.enumerate() {
        let output = device.create_buffer(HeapType::Default, 32, S::UNORDERED_ACCESS)?;
        let table = device.create_compute_pipeline(shader)?.create_table()?;
        if shader == DXIL_WIDE_BUFFER || shader == DXIL_INDEXED_CB || shader == DXIL_LINEAR_CB {
            let cb = device.create_buffer(HeapType::Upload, 256, S::GENERIC_READ)?;
            cb.write(0, bytemuck::cast_slice(&WIDE_FACTORS))?;
            table.write_cbv(0, Some((&cb, 0..256)))?;
            if shader == DXIL_INDEXED_CB {
                let cb = device.create_buffer(HeapType::Upload, 256, S::GENERIC_READ)?;
                let reversed = WIDE_FACTORS.map(|[a, b]| [b, a]);
                cb.write(0, bytemuck::cast_slice(&reversed))?;
                table.write_cbv(1, Some((&cb, 0..256)))?;
            }
        }
        if let Some(format) = format {
            table.write_typed_srv(0, format, Some((&source, 0..32)))?;
            table.write_typed_uav(0, format, Some((&output, 0..32)))?;
        } else {
            let floats;
            let src = if shader == UNORDERED {
                floats = device.create_buffer(HeapType::Upload, 32, S::GENERIC_READ)?;
                floats.write(0, bytemuck::cast_slice(&FLOAT_PAIRS))?;
                &floats
            } else {
                &source
            };
            table.write_srv(0, Some((src, 0..32)))?;
            table.write_uav(0, Some((&output, 0..32)))?;
        }
        list.set_compute_table(&table);
        list.dispatch([1; 3]);
        list.transition_buffer(
            &output,
            S::UNORDERED_ACCESS,
            S::COPY_SOURCE,
            Transition::Full,
        );
        list.copy_buffer_region(&result, i as u32 * 32, &output, 0, 32);
    }
    let lanes = device.create_buffer(HeapType::Upload, 128, S::GENERIC_READ)?;
    let initial = std::array::from_fn::<_, 32, _>(|i| i as u32 + 1);
    lanes.write(0, bytemuck::cast_slice(&initial))?;
    let sums = device.create_buffer(HeapType::Default, 128, S::COPY_DEST)?;
    list.copy_buffer_region(&sums, 0, &lanes, 0, 128);
    list.transition_buffer(&sums, S::COPY_DEST, S::UNORDERED_ACCESS, Transition::Full);
    let wave = device
        .create_compute_pipeline(include_bytes!("../support/dxil/divergent.cs.dxil"))?
        .create_table()?;
    wave.write_srv(0, Some((&lanes, 0..128)))?;
    wave.write_uav(0, Some((&sums, 0..128)))?;
    list.set_compute_table(&wave);
    list.dispatch([1; 3]);
    list.transition_buffer(&sums, S::UNORDERED_ACCESS, S::COPY_SOURCE, Transition::Full);
    list.copy_buffer_region(&result, DXIL_WAVE_OFFSET, &sums, 0, 128);

    use ringdx::graphics::{BufferImageCopy, PixelFormat, Rect, TypedFormat};
    let format = PixelFormat::Typed(TypedFormat::R32Uint);
    let src = device.create_texture_2d([8, 1], format, 1, 0, S::COPY_DEST)?;
    let dst = device.create_texture_2d([8, 1], format, 1, 4, S::UNORDERED_ACCESS)?;
    let row = BufferImageCopy {
        offset: 0,
        pitch: 256,
        region: Rect {
            left: 0,
            top: 0,
            right: 8,
            bottom: 1,
        },
        to_image: true,
    };
    list.copy_buffer_texture(&upload, &src, row);
    list.transition_texture(
        &src,
        S::COPY_DEST,
        S::NON_PIXEL_SHADER_RESOURCE,
        Transition::Full,
    );
    let table = device
        .create_compute_pipeline(include_bytes!("../support/dxil/typed_dims.cs.dxil"))?
        .create_table()?;
    table.write_texture_srv(0, Some(&src))?;
    table.write_texture_uav(0, Some(&dst))?;
    list.set_compute_table(&table);
    list.dispatch([1; 3]);
    list.transition_texture(&dst, S::UNORDERED_ACCESS, S::COPY_SOURCE, Transition::Full);
    list.copy_buffer_texture(
        &result,
        &dst,
        BufferImageCopy {
            offset: DXIL_TEXTURE_OFFSET,
            to_image: false,
            ..row
        },
    );
    list.close()?;
    device
        .create_command_queue(QueueType::Compute, 0, 0)?
        .execute_command_lists(&[&list])?;
    device.submit(renderer)?;
    result.readback(renderer, 0, DXIL_RESULT_SIZE).await
}

async fn structured_counts(
    renderer: &mut Renderer,
    device: &d3d12::Device,
) -> d3d12::Result<Vec<u32>> {
    let upload = device.create_buffer(HeapType::Upload, 12, S::GENERIC_READ)?;
    upload.write(0, bytemuck::cast_slice(&[9u32, 1, 77]))?;
    let storage = device.create_buffer(HeapType::Default, 4104, S::COMMON)?;
    let result = device.create_buffer(HeapType::Readback, 40, S::COPY_DEST)?;
    let transformed = device.create_buffer(HeapType::Default, 16, S::COMMON)?;
    let transform = device
        .create_compute_pipeline(include_bytes!("../support/dxil/transform.cs.dxil"))?
        .create_table()?;
    transform.write_srv(0, Some((&storage, 0..16)))?;
    transform.write_uav(0, Some((&transformed, 0..16)))?;
    let append = device
        .create_compute_pipeline(include_bytes!("../support/dxil/append.cs.dxil"))?
        .create_table()?;
    append.write_uav_with_counter(0, (&storage, 0..16), (&storage, 4096))?;
    let pipeline = device
        .create_compute_pipeline(&modern_shader_bytes::compute_counter_shader(true, false))?;
    let table = pipeline.create_table()?;
    table.write_uav_with_counter(0, (&storage, 0..16), (&storage, 4096))?;
    let allocator = device.create_command_allocator(QueueType::Compute)?;
    let mut list = device.create_command_list(0, &allocator)?;
    list.copy_buffer_region(&storage, 0, &upload, 0, 4);
    list.copy_buffer_region(&storage, 4096, &upload, 4, 8);
    list.transition_buffer(
        &storage,
        S::COPY_DEST,
        S::UNORDERED_ACCESS,
        Transition::Full,
    );
    list.set_compute_table(&table);
    list.dispatch([1; 3]);
    list.uav_barrier(Some(&storage));
    list.set_compute_table(&append);
    list.dispatch([1; 3]);
    list.transition_buffer(
        &storage,
        S::UNORDERED_ACCESS,
        S::COPY_SOURCE,
        Transition::Full,
    );
    list.copy_buffer_region(&result, 0, &storage, 0, 16);
    list.copy_buffer_region(&result, 16, &storage, 4096, 8);
    list.transition_buffer(
        &storage,
        S::COPY_SOURCE,
        S::NON_PIXEL_SHADER_RESOURCE,
        Transition::Full,
    );
    list.set_compute_table(&transform);
    list.dispatch([4, 1, 1]);
    list.transition_buffer(
        &transformed,
        S::UNORDERED_ACCESS,
        S::COPY_SOURCE,
        Transition::Full,
    );
    list.copy_buffer_region(&result, 24, &transformed, 0, 16);
    list.close()?;
    let queue = device.create_command_queue(QueueType::Compute, 0, 0)?;
    queue.execute_command_lists(&[&list])?;
    device.submit(renderer)?;
    let bytes = result.readback(renderer, 0, 40).await?;
    Ok(bytes
        .chunks_exact(4)
        .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
        .collect())
}

async fn compute(
    renderer: &mut Renderer,
    device: &d3d12::Device,
    shader: &[u8],
) -> d3d12::Result<std::rc::Rc<[u8]>> {
    let source = device.create_buffer(HeapType::Upload, 36, S::GENERIC_READ)?;
    // Count and the first dispatch's X dimension start at zero and are GPU-authored.
    let initial = [0u32, 0, 1, 1, 0, 2, 1, 1, 0];
    source.write(0, bytemuck::cast_slice(&initial))?;
    let arguments = device.create_buffer(HeapType::Default, 36, S::COMMON)?;
    let destination = device.create_buffer(HeapType::Default, 32, S::COMMON)?;
    let readback = device.create_buffer(HeapType::Readback, 32, S::COPY_DEST)?;
    let bytes = std::rc::Rc::new(Readback::default());
    let mapping = readback.map(renderer, None, bytes.clone()).await?;
    let allocator = device.create_command_allocator(QueueType::Compute)?;
    let mut producer = device.create_command_list(0, &allocator)?;
    producer.copy_buffer_region(&arguments, 0, &source, 0, 36);
    producer.transition_buffer(
        &arguments,
        S::COPY_DEST,
        S::UNORDERED_ACCESS,
        Transition::Full,
    );
    let store = device.create_compute_pipeline(&modern_shader_bytes::compute_store_raw_word(1))?;
    for offset in [0, 4] {
        let table = store.create_table()?;
        table.write_uav(0, Some((&arguments, offset..offset + 4)))?;
        producer.set_compute_table(&table);
        producer.dispatch([1, 1, 1]);
    }
    producer.transition_buffer(
        &arguments,
        S::UNORDERED_ACCESS,
        S::INDIRECT_ARGUMENT,
        Transition::Full,
    );
    producer.close()?;

    let queue = device.create_command_queue(QueueType::Compute, 0, 0)?;
    let direct = device.create_command_queue(QueueType::Direct, 0, 0)?;
    let timeline = device.create_fence(0, 0)?;
    let value = (1u64 << 53) + 3;
    direct.wait(&timeline, value)?;
    let graphics = device.create_command_allocator(QueueType::Direct)?;
    let mut list = device.create_command_list(0, &graphics)?;
    let table = device.create_compute_pipeline(shader)?.create_table()?;
    let signature = device.create_command_signature(IndirectOperation::Dispatch, 16, 1)?;
    list.set_compute_table(&table);
    list.execute_indirect(&signature, 2, &arguments, 4, Some((&arguments, 0)));
    list.transition_buffer(
        &destination,
        S::UNORDERED_ACCESS,
        S::COPY_SOURCE,
        Transition::Full,
    );
    list.copy_buffer_region(&readback, 0, &destination, 0, 32);
    list.close()?;
    table.write_uav(0, Some((&destination, 0..32)))?;
    direct.execute_command_lists(&[&list])?;
    let delivered = device.create_fence(0, 0)?;
    direct.signal(&delivered, 1)?;
    table.write_uav(0, None)?;
    queue.execute_command_lists(&[&producer])?;
    queue.signal(&timeline, value)?;
    graphics.reset()?;
    allocator.reset()?;
    device.submit(renderer)?;
    while device.has_pending_work() {
        device.queue_progress().await?;
        device.submit(renderer)?;
    }
    delivered.wait(1)?.wait().await?;
    mapping.unmap(None)?;
    Ok(std::rc::Rc::from(&bytes.0.borrow()[..]))
}

#[derive(Clone, Copy, Debug)]
enum RasterPath {
    Dxbc,
    Dxil,
    PlacedUav,
    Geometry,
    Tessellation,
    WaveVertex,
    WaveAtomic,
    WaveVertexAtomic,
    WaveGeometryAtomic,
    WaveTessellationAtomic,
    WaveGeometry,
    WaveTessellation,
}

impl RasterPath {
    fn placed_uav(self) -> bool {
        matches!(
            self,
            Self::PlacedUav
                | Self::WaveAtomic
                | Self::WaveVertexAtomic
                | Self::WaveGeometryAtomic
                | Self::WaveTessellationAtomic
        )
    }

    fn waves(self) -> bool {
        matches!(
            self,
            Self::WaveVertex
                | Self::WaveAtomic
                | Self::WaveVertexAtomic
                | Self::WaveGeometryAtomic
                | Self::WaveTessellationAtomic
                | Self::WaveGeometry
                | Self::WaveTessellation
        )
    }
}

async fn raster(
    renderer: &mut Renderer,
    device: &d3d12::Device,
    indexed: bool,
    path: RasterPath,
) -> d3d12::Result<Vec<u8>> {
    use ringdx::graphics::{
        PixelFormat,
        modern::{InputTopology, VertexAttribute, VertexFormat},
        programmable::{Assembly, IndexWidth},
    };
    let target = device.create_render_target(8, 8, PixelFormat::Abgr8888, S::COMMON)?;
    // A zero-count record separates two live triangles. Executing the fourth
    // would overwrite the untouched black half with green.
    let dxil = !matches!(path, RasterPath::Dxbc);
    let stride = if dxil { 32 } else { 16 };
    let triangle = device.create_buffer(HeapType::Upload, 9 * stride, S::GENERIC_READ)?;
    let vertices = [
        [-1f32, -1., 0., 1.],
        [-1., 1., 0., 1.],
        [0., -1., 0., 1.],
        [0., -1., 0., 1.],
        [-1., 1., 0., 1.],
        [0., 1., 0., 1.],
        [-1., -1., 0., 1.],
        [-1., 3., 0., 1.],
        [3., -1., 0., 1.],
    ];
    if dxil {
        triangle.write(0, bytemuck::cast_slice(&vertices.map(|p| [p, [1.0; 4]])))?;
    } else {
        triangle.write(0, bytemuck::cast_slice(&vertices))?;
    }
    let upload = device.create_buffer(HeapType::Upload, 84, S::GENERIC_READ)?;
    let bias = if indexed { u32::MAX } else { 0 };
    upload.write(
        0,
        bytemuck::cast_slice(&[
            0u32, 3, 1, 0, bias, 0, 0, 1, 6, bias, 0, 3, 1, 3, bias, 0, 3, 1, 6, bias, 0,
        ]),
    )?;
    // The argument records start four bytes into a placed sibling of the
    // writable pixel range. Count and data are produced on the same list.
    let (args, placed) = if path.placed_uav() {
        let heap = device.create_buffer_heap(HeapType::Default, 2 * 65536)?;
        let output = device.create_placed_buffer(&heap, 0, 32, S::UNORDERED_ACCESS)?;
        let args = device.create_placed_buffer(&heap, 65536, 84, S::COMMON)?;
        let result = device.create_buffer(HeapType::Readback, 32, S::COPY_DEST)?;
        (args, Some((output, result)))
    } else {
        (
            device.create_buffer(HeapType::Default, 84, S::COMMON)?,
            None,
        )
    };
    let pipeline = if dxil {
        let mut shaders = d3d12::ShaderSet {
            vertex: include_bytes!("../support/dxil/passthrough.vs.dxil"),
            pixel: include_bytes!("../support/dxil/tint.ps.dxil"),
            ..Default::default()
        };
        if matches!(path, RasterPath::WaveVertexAtomic) {
            shaders.vertex = include_bytes!("../support/dxil/wave_vertex_atomic.vs.dxil");
        } else if matches!(path, RasterPath::PlacedUav) {
            shaders.pixel = include_bytes!("../support/dxil/mesh_write.ps.dxil");
        }
        if matches!(path, RasterPath::WaveAtomic) {
            shaders.pixel = include_bytes!("../support/dxil/wave_atomic.ps.dxil");
        }
        if matches!(path, RasterPath::WaveVertex | RasterPath::WaveAtomic) {
            shaders.vertex = include_bytes!("../support/dxil/wave.vs.dxil");
        }
        let topology = if matches!(path, RasterPath::WaveTessellationAtomic) {
            shaders.hull = include_bytes!("../support/dxil/wave_atomic.hs.dxil");
            shaders.domain = include_bytes!("../support/dxil/wave_atomic.ds.dxil");
            InputTopology::Patch(3)
        } else if matches!(path, RasterPath::WaveTessellation) {
            shaders.hull = include_bytes!("../support/dxil/wave.hs.dxil");
            shaders.domain = include_bytes!("../support/dxil/wave.ds.dxil");
            InputTopology::Patch(3)
        } else if matches!(path, RasterPath::Tessellation) {
            shaders.hull = include_bytes!("../support/dxil/triangle.hs.dxil");
            shaders.domain = include_bytes!("../support/dxil/triangle.ds.dxil");
            InputTopology::Patch(3)
        } else {
            if matches!(path, RasterPath::Geometry) {
                shaders.geometry = include_bytes!("../support/dxil/triangle.gs.dxil");
            } else if matches!(path, RasterPath::WaveGeometryAtomic) {
                shaders.geometry = include_bytes!("../support/dxil/wave_atomic.gs.dxil");
            } else if matches!(path, RasterPath::WaveGeometry) {
                shaders.geometry = include_bytes!("../support/dxil/wave.gs.dxil");
            }
            InputTopology::Regular(Assembly::Triangles)
        };
        device.create_graphics_pipeline_stages(
            shaders,
            topology,
            &[
                VertexAttribute {
                    location: 0,
                    offset: 0,
                    format: VertexFormat::Float4,
                },
                VertexAttribute {
                    location: 1,
                    offset: 16,
                    format: VertexFormat::Float4,
                },
            ],
        )?
    } else {
        device.create_graphics_pipeline(
            &modern_shader_bytes::position_only_vertex_shader(),
            &modern_shader_bytes::color_target_pixel_shader([0., 1., 0., 1.]),
            Assembly::Triangles,
            &[VertexAttribute {
                location: 0,
                offset: 0,
                format: VertexFormat::Float4,
            }],
        )?
    };
    let allocator = device.create_command_allocator(QueueType::Direct)?;
    let mut list = device.create_command_list(0, &allocator)?;
    list.copy_buffer_region(&args, 0, &upload, 0, 84);
    list.transition_buffer(&args, S::COPY_DEST, S::UNORDERED_ACCESS, Transition::Full);
    let store = device
        .create_compute_pipeline(&modern_shader_bytes::compute_store_raw_word(3))?
        .create_table()?;
    store.write_uav(0, Some((&args, 0..4)))?;
    list.set_compute_table(&store);
    list.dispatch([1, 1, 1]);
    list.transition_buffer(
        &args,
        S::UNORDERED_ACCESS,
        S::INDIRECT_ARGUMENT,
        Transition::Full,
    );
    list.transition_texture(&target, S::COMMON, S::RENDER_TARGET, Transition::Full);
    list.clear_render_target(&target, [0., 0., 0., 1.]);
    list.set_render_target(&target);
    list.set_vertex_buffer(&triangle, 0, stride);
    if let Some((output, _)) = &placed {
        let table = pipeline.create_table()?;
        let stage = match path {
            RasterPath::WaveVertexAtomic => table.vertex(),
            RasterPath::WaveGeometryAtomic => table.geometry()?,
            RasterPath::WaveTessellationAtomic => {
                table.hull()?.write_uav(0, Some((output, 0..32)))?;
                table.domain()?
            }
            _ => table.pixel(),
        };
        stage.write_uav(0, Some((output, 0..32)))?;
        list.set_graphics_table(&table);
    } else {
        list.set_graphics_pipeline(&pipeline);
    }
    let operation = if indexed {
        let indices = device.create_buffer(HeapType::Upload, 20, S::GENERIC_READ)?;
        indices.write(0, bytemuck::cast_slice(&[1u16, 2, 3, 4, 5, 6, 7, 8, 9, 0]))?;
        list.set_index_buffer(&indices, 0, IndexWidth::U16);
        IndirectOperation::DrawIndexed
    } else {
        IndirectOperation::Draw
    };
    if matches!(path, RasterPath::WaveVertexAtomic) {
        list.draw_instanced(0..3, 0..1);
    } else if path.waves() {
        // A single batch exposes the six VS and two GS/patch invocations
        // to the corresponding stage collective.
        list.draw_instanced(0..6, 0..1);
    } else {
        let signature = device.create_command_signature(operation, 20, 0)?;
        list.execute_indirect(&signature, 4, &args, 4, Some((&args, 0)));
    }
    if let Some((output, result)) = &placed {
        list.transition_buffer(
            output,
            S::UNORDERED_ACCESS,
            S::COPY_SOURCE,
            Transition::Full,
        );
        list.copy_buffer_region(result, 0, output, 0, 32);
    }
    list.transition_texture(&target, S::RENDER_TARGET, S::COPY_SOURCE, Transition::Full);
    list.close()?;
    let queue = device.create_command_queue(QueueType::Direct, 0, 0)?;
    queue.execute_command_lists(&[&list])?;
    device.submit(renderer)?;
    if let Some((_, result)) = placed {
        return Ok(result.readback(renderer, 0, 32).await?.to_vec());
    }
    target.read_pixels(renderer).await
}

async fn pitched_copy(renderer: &mut Renderer, device: &d3d12::Device) -> d3d12::Result<Vec<u8>> {
    use ringdx::graphics::{BufferImageCopy, PixelFormat, Rect};
    let upload = device.create_buffer(HeapType::Upload, 512, S::GENERIC_READ)?;
    upload.write(0, &[9, 10, 11, 12, 1, 2, 3, 4])?;
    upload.write(256, &[13, 14, 15, 16, 5, 6, 7, 8])?;
    let a = device.create_texture_2d([2, 2], PixelFormat::Abgr8888, 1, 0, S::COPY_DEST)?;
    let b = device.create_texture_2d([2, 2], PixelFormat::Abgr8888, 1, 0, S::COPY_DEST)?;
    let queue = device.create_command_queue(QueueType::Direct, 0, 0)?;
    let allocator = device.create_command_allocator(QueueType::Direct)?;
    let mut list = device.create_command_list(0, &allocator)?;
    let region = Rect {
        left: 0,
        top: 0,
        right: 2,
        bottom: 2,
    };
    list.copy_buffer_texture(
        &upload,
        &a,
        BufferImageCopy {
            offset: 0,
            pitch: 256,
            region,
            to_image: true,
        },
    );
    list.transition_texture(&a, S::COPY_DEST, S::COPY_SOURCE, Transition::Full);
    for x in [0, 1] {
        list.copy_texture_region(
            &b,
            [1 - x, 0],
            &a,
            Rect {
                left: x,
                right: x + 1,
                ..region
            },
        );
    }
    list.transition_texture(&b, S::COPY_DEST, S::COPY_SOURCE, Transition::Full);
    list.close()?;
    queue.execute_command_lists(&[&list])?;
    device.submit(renderer)?;
    b.read_pixels(renderer).await
}

async fn queries(
    renderer: &mut Renderer,
    device: &d3d12::Device,
    counted: bool,
) -> d3d12::Result<Vec<u64>> {
    use d3d12::{QueryHeapType, QueryType};
    use ringdx::graphics::{
        PixelFormat,
        modern::{VertexAttribute, VertexFormat},
        programmable::{Assembly, IndexWidth},
    };
    let target = device.create_render_target(8, 8, PixelFormat::Abgr8888, S::RENDER_TARGET)?;
    let triangle = device.create_buffer(HeapType::Upload, 48, S::GENERIC_READ)?;
    triangle.write(
        0,
        bytemuck::cast_slice(&[[-1f32, -1., 0., 1.], [-1., 3., 0., 1.], [3., -1., 0., 1.]]),
    )?;
    let pipeline = device.create_graphics_pipeline(
        &modern_shader_bytes::position_only_vertex_shader(),
        &modern_shader_bytes::color_target_pixel_shader([0., 1., 0., 1.]),
        Assembly::TriangleStrip,
        &[VertexAttribute {
            location: 0,
            offset: 0,
            format: VertexFormat::Float4,
        }],
    )?;
    // With primitive restart disabled, 0xffff must fetch the third vertex.
    let indices = device.create_buffer(HeapType::Upload, 8, S::GENERIC_READ)?;
    indices.write(0, bytemuck::cast_slice(&[65533u16, 65534, 65535, 0]))?;
    let source = device.create_buffer(HeapType::Upload, 24, S::GENERIC_READ)?;
    source.write(0, bytemuck::cast_slice(&[9u64, 1 << 45, 0]))?;
    let result = device.create_buffer(HeapType::Default, 16, S::COPY_DEST)?;
    let readback = device.create_buffer(HeapType::Readback, 72, S::COPY_DEST)?;
    let heap = device.create_query_heap(QueryHeapType::Occlusion, 5, 0)?;
    let allocator = device.create_command_allocator(QueueType::Direct)?;
    let mut list = device.create_command_list(0, &allocator)?;
    list.set_render_target(&target);
    list.set_vertex_buffer(&triangle, 0, 16);
    list.set_graphics_pipeline(&pipeline);
    list.set_index_buffer(&indices, 0, IndexWidth::U16);
    let second = if counted {
        QueryType::Occlusion
    } else {
        QueryType::BinaryOcclusion
    };
    for (i, kind) in [(0, QueryType::BinaryOcclusion), (1, second)] {
        list.begin_query(&heap, kind, i);
        list.draw_indexed_instanced(0..3, 0..1, -65533);
        list.end_query(&heap, kind, i);
        list.resolve_query_data(&heap, kind, i..i + 1, &result, 8 * i);
    }
    // Keep the shader and geometry fixed. Scissor to zero or one pixel,
    // then cover all 8x8 pixels on a four-sample attachment.
    let msaa = device.create_texture_2d([8, 8], PixelFormat::Abgr8888, 4, 1, S::RENDER_TARGET)?;
    for (i, extent) in [(2, 0), (3, 1), (4, 8)] {
        if i == 4 {
            list.set_render_target(&msaa);
        }
        list.set_scissor_rects(&[ringdx::graphics::SignedRect::new(0, 0, extent, extent)]);
        list.begin_query(&heap, second, i);
        list.draw_indexed_instanced(0..3, 0..1, -65533);
        list.end_query(&heap, second, i);
    }
    list.resolve_query_data(&heap, second, 2..5, &readback, 48);
    list.transition_buffer(&result, S::COPY_DEST, S::COPY_SOURCE, Transition::Full);
    list.copy_buffer_region(&readback, 0, &result, 0, 16);
    list.transition_buffer(
        &result,
        S::COPY_SOURCE,
        S::INDIRECT_ARGUMENT,
        Transition::Full,
    );
    // Overwrite the predicate itself on the passing branch. The second
    // copy still uses the snapshot taken by SetPredication.
    list.set_predication(Some(&result), 0, false);
    list.transition_buffer(
        &result,
        S::INDIRECT_ARGUMENT,
        S::COPY_DEST,
        Transition::Full,
    );
    list.copy_buffer_region(&result, 0, &source, 16, 8);
    list.copy_buffer_region(&readback, 24, &source, 0, 8);
    list.set_predication(None, 0, false);
    list.copy_buffer_region(&result, 8, &source, 8, 8);
    list.transition_buffer(
        &result,
        S::COPY_DEST,
        S::INDIRECT_ARGUMENT,
        Transition::Full,
    );
    for (i, offset, skip_nonzero) in [(2, 0, false), (4, 8, true), (5, 8, false)] {
        list.set_predication(Some(&result), offset, skip_nonzero);
        list.copy_buffer_region(&readback, i * 8, &source, 0, 8);
    }
    list.close()?;
    let queue = device.create_command_queue(QueueType::Direct, 0, 0)?;
    queue.execute_command_lists(&[&list])?;
    device.submit(renderer)?;
    let bytes = readback.readback(renderer, 0, 72).await?;
    Ok(bytes
        .chunks_exact(8)
        .map(|v| u64::from_le_bytes(v.try_into().unwrap()))
        .collect())
}

async fn placed_inheritance(
    renderer: &mut Renderer,
    device: &d3d12::Device,
) -> d3d12::Result<Vec<u8>> {
    use ringdx::graphics::PixelFormat;
    let heap = d3d12::TextureHeap::new(device, 65536, 65536, 0x84)?;
    let place = |state| heap.place_2d(device, 0, [8, 4], PixelFormat::Abgr8888, 1, state);
    let target = place(S::RENDER_TARGET)?;
    let inherited = place(S::COMMON)?;
    let allocator = device.create_command_allocator(QueueType::Direct)?;
    let mut list = device.create_command_list(1, &allocator)?;
    list.clear_render_target(&target, [1., 0., 1., 1.]);
    list.texture_aliasing_barrier(Some(&target), Some(&inherited));
    list.transition_texture(&inherited, S::COMMON, S::COPY_SOURCE, Transition::Full);
    list.close()?;
    let queue = device.create_command_queue(QueueType::Direct, 0, 0)?;
    queue.execute_command_lists(&[&list])?;
    drop((list, target, heap));
    device.submit(renderer)?;
    inherited.read_pixels(renderer).await
}

async fn sample_edge(
    renderer: &mut Renderer,
    device: &d3d12::Device,
    width: u32,
    compressed: bool,
) -> d3d12::Result<Vec<u8>> {
    use ringdx::graphics::{
        AddressMode, BufferImageCopy, PixelFormat, Rect,
        modern::{Filter, SamplerDesc, VertexAttribute, VertexFormat},
        programmable::Assembly,
    };
    let format = PixelFormat::Abgr8888;
    let (source, edge, offset, bytes) = if compressed {
        (
            PixelFormat::Compressed(ringdx::graphics::CompressedFormat::Bc1Unorm),
            4,
            8,
            &[0, 248, 0, 0, 0, 0, 0, 0][..],
        )
    } else {
        (format, 1, 4, &[64, 128, 192, 255][..])
    };
    let image = device.create_texture_2d([width, edge], source, 1, 0, S::COPY_DEST)?;
    let target = device.create_render_target(1, 1, format, S::RENDER_TARGET)?;
    let pixels = device.create_buffer(HeapType::Upload, 512, S::GENERIC_READ)?;
    pixels.write(offset, bytes)?;
    let constants = device.create_buffer(HeapType::Upload, 256, S::GENERIC_READ)?;
    constants.write(0, bytemuck::cast_slice(&[0.5f32, 0.25, 1.0, 1.0]))?;
    let vertices = device.create_buffer(HeapType::Upload, 72, S::GENERIC_READ)?;
    let uv = 1.0 - 0.5 / width as f32;
    vertices.write(
        0,
        bytemuck::cast_slice(&[
            [-1f32, -1., 0., 1., uv, 0.5],
            [-1., 3., 0., 1., uv, 0.5],
            [3., -1., 0., 1., uv, 0.5],
        ]),
    )?;
    let pso = device.create_graphics_pipeline(
        include_bytes!("../support/dxil/uv.vs.dxil"),
        include_bytes!("../support/dxil/inputs.ps.dxil"),
        Assembly::Triangles,
        &[
            VertexAttribute {
                location: 0,
                offset: 0,
                format: VertexFormat::Float4,
            },
            VertexAttribute {
                location: 1,
                offset: 16,
                format: VertexFormat::Float2,
            },
        ],
    )?;
    let table = pso.create_table()?;
    let sampler = SamplerDesc {
        min: Filter::Point,
        mag: Filter::Point,
        mip: Filter::Point,
        u: AddressMode::Clamp,
        v: AddressMode::Clamp,
        w: AddressMode::Clamp,
        lod_min: 0.,
        lod_max: 0.,
    };
    table.pixel().write_sampler(0, Some(sampler.into()))?;
    table.pixel().write_texture_srv(0, Some(&image))?;
    table.pixel().write_cbv(0, Some((&constants, 0..256)))?;
    let allocator = device.create_command_allocator(QueueType::Direct)?;
    let mut list = device.create_command_list(0, &allocator)?;
    list.copy_buffer_texture(
        &pixels,
        &image,
        BufferImageCopy {
            offset,
            pitch: 256,
            to_image: true,
            region: Rect {
                left: width - edge,
                top: 0,
                right: width,
                bottom: edge,
            },
        },
    );
    list.transition_texture(
        &image,
        S::COPY_DEST,
        S::PIXEL_SHADER_RESOURCE,
        Transition::Full,
    );
    list.set_render_target(&target);
    list.set_graphics_table(&table);
    list.set_vertex_buffer(&vertices, 0, 24);
    list.draw_instanced(0..3, 0..1);
    list.transition_texture(&target, S::RENDER_TARGET, S::COPY_SOURCE, Transition::Full);
    list.close()?;
    let queue = device.create_command_queue(QueueType::Direct, 0, 0)?;
    queue.execute_command_lists(&[&list])?;
    device.submit(renderer)?;
    target.read_pixels(renderer).await
}

// This measurement has a stricter admission rule than browser-profiles.
// Silent skips on an unqualified backend would be indistinguishable from
// a renderer with zero GPU allocations, passes and transfers.
pub(super) async fn measure_stages(
    renderer: &mut Renderer,
    phase: &js_sys::Function,
) -> Result<(), JsValue> {
    let adapter = Factory::new(vec![AdapterDesc::new(228)])
        .map_err(js)?
        .enum_adapter(0)
        .map_err(js)?;
    let device = Devices::default()
        .create(1, adapter, renderer)
        .map_err(js)?;
    let caps = device.raster_capabilities();
    if !caps.rasterizer_ordered_views
        || caps.conservative_rasterization_tier < 1
        || !ringdx::graphics::Renderer::supports_counted_occlusion(renderer)
        || !ringdx::graphics::Renderer::supports_color_sample_positions(renderer)
        || device.qualification().tiled_resources_tier < 3
    {
        return Err(js(
            "modern-verification requires counted queries, ROV, conservative raster, sample positions and volume tiling",
        ));
    }
    macro_rules! verify {
        ($name:expr,$work:expr) => {
            super::modern_phase(phase, $name)?;
            $work.await.map_err(stage($name))?;
            super::modern_phase(phase, "")?;
        };
    }
    verify_raster_queries(renderer, &device, Some(phase)).await?;
    verify!("12 mesh", verify_mesh_dispatch(renderer));
    verify!("12 sampler feedback", verify_sampler_feedback(renderer));
    verify!("12 ordered", verify_ordered(renderer, &device));
    verify!("12 positions", verify_sample_positions(renderer, &device));
    measure_sample_position_costs(renderer, &device, phase).await?;
    verify!("12 depth pattern", verify_depth_positions(renderer));
    verify!("12 planes", verify_depth_planes(renderer));
    verify!("12 sparse", verify_tiles(renderer, &device));
    verify!("12 volume", verify_reserved_volume(renderer, &device));
    verify!("12 preraster", verify_preraster(renderer, &device));
    verify!("12 typeless checkout", verify_typeless_checkout(renderer));
    for exchange in [
        PixelExchange::Wave,
        PixelExchange::Branch,
        PixelExchange::Loop,
        PixelExchange::Wide,
        PixelExchange::Quad,
        PixelExchange::Mixed,
        PixelExchange::Coverage,
    ] {
        let name = format!("12 pixel {exchange:?}");
        super::modern_phase(phase, &name)?;
        verify_pixel_exchange(renderer, &device, exchange).await?;
        super::modern_phase(phase, "")?;
    }
    Ok(())
}
