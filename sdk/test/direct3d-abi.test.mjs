import assert from "node:assert/strict";
import {test} from "node:test";
import { createDirect3dAbi } from "../direct3d-abi.js";

for (const version of ["d3d8", "d3d9", "d3d9_ex"]) for (const ptr of [4, 8]) {
  test(`${version} structures use Windows ${ptr * 8}-bit sizes, alignment and pointer widths`, () => {
    const abi = createDirect3dAbi(version, ptr);
    const eight = version === "d3d8", x64 = ptr === 8;
    assert.equal(abi.sizes.presentation, eight ? x64 ? 56 : 52 : x64 ? 64 : 56);
    assert.equal(abi.sizes.creation, x64 ? 24 : 16);
    assert.equal(abi.sizes.caps, eight ? 212 : 304);
    assert.equal(abi.sizes.adapterIdentifier, (eight ? 1068 : 1100) + (x64 ? 4 : 0));
    const handle = x64 ? 0xfe123456789abcden : 0xfedcba98n;
    const arena = new Uint8Array(abi.sizes.presentation + 12).fill(0xbb);
    const span = arena.subarray(7, 7 + abi.sizes.presentation);
    const p = { width: 1024, height: 768, format: "xrgb8888", sample_count: 4, sample_quality: 0,
      back_buffer_count: 1, swap_effect: "discard", device_window: handle, windowed: true,
      flags: 0, refresh_hz: 0, depth: "depth24_stencil8", interval: 1 };
    abi.writePresentation(span, p);
    assert.deepEqual(abi.readPresentation(span), p);
    const offset = eight ? 24 : x64 ? 32 : 28;
    const native = new DataView(span.buffer, span.byteOffset, span.byteLength);
    assert.equal(x64 ? native.getBigUint64(offset, true) : BigInt(native.getUint32(offset, true)), handle);
    assert.ok(arena.subarray(0, 7).every(x => x === 0xbb));
    assert.ok(arena.subarray(7 + span.byteLength).every(x => x === 0xbb));
    const snapshot = span.slice();
    assert.throws(() => abi.writePresentation(span, {...p, device_window: 1n << BigInt(ptr * 8)}), { hresult: 0x8876086c });
    assert.deepEqual(span, snapshot);
    assert.throws(() => abi.readPresentation(span.subarray(1)), { hresult: 0x8876086c });
    abi.write("presentation", span, {Windowed: 1, SwapEffect: 1});
    assert.equal(abi.readPresentation(span, {width: 640, height: 480, format: "xrgb8888"}).width, 640);
    const creation = new Uint8Array(abi.sizes.creation);
    const cp = {adapter: 0, device_type: 1, focus_window: handle, behavior_flags: 0x40};
    abi.writeCreation(creation, cp);
    assert.deepEqual(abi.readCreation(creation), cp);
    const identifier = new Uint8Array(abi.sizes.adapterIdentifier);
    abi.writeAdapterIdentifier(identifier, {driver: "ringdx", description: "WebGPU", device_name: "DISPLAY1",
      vendor_id: 0x1234, device_id: 0x5678, driver_version: 0x2345678abn});
    const id = abi.read("adapterIdentifier", identifier);
    assert.equal(id.DriverVersion, 0x2345678abn);
    assert.equal(id.WHQLLevel, 0);
    assert.equal(id.Driver[6], 0);
    assert.equal(id.VendorId, 0x1234);
    const caps = new Uint8Array(abi.sizes.caps).fill(0xcc);
    abi.writeCaps(caps, {max_extent: 8192, max_vertex_constants: 96, max_streams: 8, max_render_targets: 4,
      max_point_size: 16.5, max_user_clip_planes: 6, vertex_shader_version: 0xfffe0101, pixel_shader_version: 0xffff0104,
      post_blend_srgb_convert: !eight, alpha_palette: true});
    const physical = abi.read("caps", caps);
    assert.equal(physical.MaxPointSize, 16.5);
    assert.equal(physical.MaxVertexShaderConst, 96);
    assert.equal(physical.NumSimultaneousRTs, eight ? undefined : 4);
    assert.equal(physical.VertexShaderVersion, 0xfffe0101);
    assert.ok(physical.TextureCaps & 0x80);
    if (version !== "d3d9_ex") return;
    const modes = new Uint8Array(24);
    assert.throws(() => abi.readMode("displayModeEx", modes), {hresult: 0x8876086c});
    assert.throws(() => abi.writeMode("displayModeEx", modes, {}), {hresult: 0x8876086c});
    abi.write("displayModeEx", modes, {});
    const mode = {width: 640, height: 480, format: "xrgb8888", size: 24, refresh_hz: 60, scanline_ordering: "progressive"};
    abi.writeMode("displayModeEx", modes, mode);
    assert.deepEqual(abi.readMode("displayModeEx", modes), mode);
    const filter = new Uint8Array(12);
    abi.write("displayModeFilter", filter, {Format:22,ScanLineOrdering:2});
    assert.deepEqual(abi.readMode("displayModeFilter", filter), {size:12,format:"xrgb8888",scanline_ordering:"interlaced"});
  });
}
