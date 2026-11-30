import { verifyLegacyShaderPixels, verifyModernShaderPixels } from "./shader-fixture.mjs";
import { verifyDepthPlanes, verifyMonochrome } from "./ex-fixture.mjs";
import { createSession, Direct3DCreate8, Direct3DCreate9, Direct3DCreate9Ex } from "../index.js";
import { verifyMultisampling, verifySampledTextures, verifyGeneratedCoordinates } from "./texture-fixture.mjs";

function check(condition, message) {
  if (!condition) throw new Error(message);
}

const presentation = { width: 32, height: 32, format: "xrgb8888" };

function words(values) {
  const bytes = new Uint8Array(values.length * 4);
  const data = new DataView(bytes.buffer);
  values.forEach((value, index) => data.setUint32(index * 4, value, true));
  return bytes;
}

function vertices(textured = false) {
  const stride = textured ? 24 : 16;
  const bytes = new Uint8Array(3 * stride);
  const data = new DataView(bytes.buffer);
  const positions = [[-.8, .8, .25], [-.8, -.8, .25], [.8, .8, .25]];
  positions.forEach((position, vertex) => {
    position.forEach((value, axis) => data.setFloat32(vertex * stride + axis * 4, value, true));
    data.setUint32(vertex * stride + 12, 0xff00ff00, true);
  });
  return bytes;
}

const redShader = words([
  0xffff0200,                   // ps_2_0
  0x05000051, 0xa00f0000,       // def c0
  0x3f800000, 0, 0, 0x3f800000, // (1, 0, 0, 1)
  0x02000001, 0x800f0800, 0xa0e40000, // mov oC0, c0
  0xffff,
]);

const sampleShader = words([
  0xffff0200,
  0x0200001f, 0x80000000, 0xb00f0000, // dcl t0
  0x0200001f, 0x90000000, 0xa00f0800, // dcl_2d s0
  0x03000042, 0x800f0000, 0xb0e40000, 0xa0e40800, // texld r0, t0, s0
  0x02000001, 0x800f0800, 0x80e40000, // mov oC0, r0
  0xffff,
]);

function calls(session, version, parameters = presentation) {
  const call = (op, args = {}) => session.dispatchDirect3dDevice({ op, ...args });
  const factory = call("create_factory", { version }).value;
  const device = call("create_device", { factory, presentation: parameters }).value;
  return {
    factory,
    device,
    call,
    dev: (op, args) => call(op, { device, ...args }),
    d3d9: (op, args) => call("d3d9", { request: { op, device, ...args } }).value,
    ex: (op, args) => call("d3d9_ex", { request: { op, device, ...args } }).value,
  };
}

function upload(dev, buffer_type, bytes) {
  const buffer = dev("create_buffer", { size: bytes.length, buffer_type, pool: "default" }).value;
  const lock = dev("lock_buffer", { buffer }).value;
  dev("unlock_buffer", { buffer, token: lock.token, bytes });
  return buffer;
}

function triangle(dev, primitive_count = 1) {
  dev("draw_indexed", {
    primitive: "triangle_list", base_vertex: 0, min_vertex: 0,
    vertex_count: 3, start_index: 0, primitive_count,
  });
}

function draw(dev, primitive_count = 1) {
  dev("begin_scene");
  triangle(dev, primitive_count);
  dev("end_scene");
}

function resultCode(run) {
  try {
    run();
    return 0;
  } catch (error) {
    if (typeof error.hresult !== "number") throw error;
    return error.hresult;
  }
}

async function countSamples(d3d9, render) {
  const query = d3d9("create_query", { kind: "occlusion" }).value;
  d3d9("issue_query", { query, flags: 2 });
  render();
  d3d9("issue_query", { query, flags: 1 });
  for (let attempt = 0; attempt < 150; attempt += 1) {
    const result = d3d9("get_query_data", { query, size: 4, flags: 1 }).value;
    if (result.hresult === 0) {
      d3d9("release_query", { query });
      return result.data;
    }
    await new Promise((resolve) => setTimeout(resolve, 4));
  }
  throw new Error("occlusion count did not complete");
}

function pixel(data, x, y) {
  return [...data.bytes.subarray(data.pitch * y + x * 4, data.pitch * y + x * 4 + 3)];
}

async function verifyDraw(version, programmable) {
  const session = await createSession();
  try {
    const { factory, device, call, dev, d3d9 } = calls(session, version);
    const back = dev("back_buffer", { index: 0 }).value;
    const vertex = upload(dev, "vertex", vertices());
    const index = upload(dev, "index16", new Uint8Array([0, 0, 1, 0, 2, 0]));
    dev("set_stream_source", { slot: 0, source: { buffer: vertex, offset: 0, stride: 16 } });
    dev("set_indices", { buffer: index });
    dev("set_fvf", { fvf: 0x42 }); // XYZ + diffuse
    dev("set_render_state", { state: 22, value: 1 }); // no culling
    if (programmable) {
      const shader = dev("create_shader", { bytes: redShader }).value;
      dev("set_shader", { shader, vertex: false });
    }
    dev("clear", { color: 0xff0000ff });
    draw(dev);
    session.flush();
    const first = session.stats();
    draw(dev);
    session.flush();
    const repeated = session.stats();
    check(first.bufferUploads === 2n, `${version}: expected one upload per resident buffer`);
    check(repeated.bufferUploads === first.bufferUploads, `${version}: warm draw reuploaded buffers`);
    check(first.programPipelineBuilds === 1n, `${version}: expected one warm pipeline`);
    check(repeated.programPipelineBuilds === first.programPipelineBuilds, `${version}: warm draw rebuilt its pipeline`);
    check(repeated.programBindGroupBuilds === first.programBindGroupBuilds, `${version}: unchanged draw rebuilt bindings`);
    check(repeated.readbacks === 0n, `${version}: ordinary draw read pixels back to the CPU`);

    const rendered = await session.readbackDeviceSurface(device, back, 0);
    const expected = programmable ? "0,0,255" : "0,255,0";
    check(pixel(rendered, 8, 8).join() === expected,
      `${version}: expected ${expected}, got ${pixel(rendered, 8, 8)}`);
    check(pixel(rendered, 28, 29).join() === "255,0,0", `${version}: untouched pixels changed`);

    if (programmable) {
      let visible = 0;
      for (let y = 0; y < presentation.height; y += 1) {
        for (let x = 0; x < presentation.width; x += 1) {
          if (pixel(rendered, x, y).join() === expected) visible += 1;
        }
      }
      const passes = session.stats().programRenderPasses;
      draw(dev);
      const actual = await countSamples(d3d9, () => draw(dev));
      check(visible > 200 && visible < 400 && actual === visible,
        `${version}: occlusion counted ${actual} samples, color image shows ${visible}`);
      check(session.stats().programRenderPasses - passes === 2n,
        "a counted draw may not join an uncounted pass with the same targets");
      check(await countSamples(d3d9, () => {}) === 0, `${version}: empty occlusion result`);
      const triangles = 2050;
      const repeatedIndices = new Uint8Array(triangles * 6);
      for (let offset = 0; offset < repeatedIndices.length; offset += 6) {
        repeatedIndices.set([0, 0, 1, 0, 2, 0], offset);
      }
      const overlapping = upload(dev, "index16", repeatedIndices);
      dev("set_indices", { buffer: overlapping });
      const dense = await countSamples(d3d9, () => draw(dev, triangles));
      check(dense === visible * triangles,
        `${version}: overlapping draws counted ${dense}, expected ${visible * triangles}`);
      await verifyStretch(session, device, dev, d3d9);
      await verifyMrt(session, call, factory, dev, d3d9);
    }
    if (programmable) {
      await verifySampledTextures({session, device, dev, draw, words, check, pixel});
    }
  } finally {
    session.free();
  }
}

async function verifyLights(version) {
  const session = await createSession();
  try {
    const { device, dev } = calls(session, version);
    const surface = dev("back_buffer").value;
    const positions = [[-.8,.8,.25],[-.8,-.8,.25],[.8,.8,.25]];
    const vertices = new Float32Array(positions.flatMap(p => [...p, 0, 0, -1]));
    dev("set_fvf", { fvf: 0x12 });
    dev("set_render_state", { state: 22, value: 1 });
    const zero = [0,0,0,0];
    dev("set_material", { material: { diffuse: [1,1,1,1], ambient: [1,1,1,1],
      specular: zero, emissive: zero, power: 1 } });
    const light = { kind: "directional", diffuse: [0,1,0,1], ambient: zero, specular: zero,
      position: [0,0,0], direction: [0,0,1], range: 10, attenuation: [1,0,0], falloff: 1, theta: 0, phi: 2 };
    dev("set_light", { index: 42, light });
    for (const [enable, expected] of [[false, "0,0,0"], [true, "0,255,0"]]) {
      dev("light_enable", { index: 42, enable });
      check(dev("get_light_enable", { index: 42 }).value === enable, "light enable getter");
      dev("clear", { color: 0xff0000ff });
      dev("begin_scene");
      dev("draw_up", { primitive: "triangle_list", primitive_count: 1, stride: 24, bytes: new Uint8Array(vertices.buffer) });
      dev("end_scene");
      const image = await session.readbackDeviceSurface(device, surface, 0);
      check(pixel(image, 8, 8).join() === expected, version + ": directional light " + pixel(image, 8, 8));
    }
    await verifyGeneratedCoordinates({session,device,dev,pixel,check,version,textureShader:sampleShader});
  } finally {
    session.free();
  }
}

async function verifyTextureStages() {
  const session = await createSession();
  try {
    const {device,dev} = calls(session,"d3d9");
    const surface = dev("back_buffer").value;
    dev("set_fvf",{fvf:0x42});
    dev("set_render_state",{state:22,value:1});
    const stage = (stage,state,value) => dev("set_texture_stage_state",{stage,state,value});
    stage(0, 1, 2);   // SELECTARG1
    stage(0, 2, 0);   // DIFFUSE, green
    stage(0, 28, 5);  // TEMP
    stage(1, 1, 7);   // ADD
    stage(1, 2, 5);   // TEMP
    stage(1, 3, 6);   // CONSTANT
    stage(1, 32, 0xffff0000);
    const block = dev("capture_state").value;
    stage(1, 32, 0xff0000ff);
    for (const expected of ["255,255,0","0,255,255"]) {
      dev("clear", {color:0xff000000});
      dev("begin_scene");
      dev("draw_up", {primitive:"triangle_list",primitive_count:1,stride:16,bytes:vertices()});
      dev("end_scene");
      const pixels=await session.readbackDeviceSurface(device,surface,0);
      check(pixel(pixels,8,8).join()===expected,"fixed texture cascade: "+pixel(pixels,8,8));
      dev("apply_state", {block});
    }
    check(dev("get_texture_stage_state", {stage:1,state:32}).value===0xffff0000, "stage constant getter");
  } finally {session.free();}
}

async function verifyIndependentBlending() {
  const session = await createSession();
  try {
    const { device, dev, d3d9 } = calls(session, "d3d9");
    const targets = [0, 1].map(slot => {
      const target = dev("create_image", { spec: {
        desc: { width: 32, height: 32, format: "argb8888" }, pool: "default", usage: 1, surface: true,
      } }).value;
      d3d9("color_fill", { target, color: 0x80000000 });
      dev("set_render_target", { slot, target });
      return target;
    });
    const white = 0x3f800000;
    const both = words([0xffff0200, 0x05000051, 0xa00f0000, white, white, white, white,
      0x02000001, 0x800f0800, 0xa0e40000, 0x02000001, 0x800f0801, 0xa0e40000, 0xffff]);
    dev("set_shader", { vertex: false, shader: dev("create_shader", { bytes: both }).value });
    dev("set_fvf", { fvf: 0x42 });
    for (const [state, value] of [[22, 1], [26, 1], [27, 1], [19, 14], [193, 0x204080c0],
      [206, 1], [207, 1], [208, 2], [190, 1]]) {
      dev("set_render_state", { state, value });
    }
    dev("begin_scene");
    dev("draw_up", { primitive: "triangle_list", primitive_count: 1, stride: 16, bytes: vertices() });
    dev("end_scene");
    for (const [slot, target] of targets.entries()) {
      const data = await session.readbackDeviceSurface(device, target, 0);
      const offset = data.pitch * 8 + 32;
      const bgra = [...data.bytes.subarray(offset, offset + 4)];
      const expected = slot === 0 ? "192,128,64,128" : "0,0,64,128";
      check(bgra.join() === expected, "MRT blend/write mask slot " + slot + ": " + bgra);
    }
  } finally { session.free(); }
}

async function verifySrgb(sampleCount) {
  const session = await createSession();
  try {
    const { device, dev } = calls(session, "d3d9", { ...presentation, sample_count: sampleCount });
    const target = dev("back_buffer").value;
    const texture = dev("create_image", { spec: {
      desc: { width: 2, height: 1, format: "argb8888" }, pool: "managed",
    } }).value;
    const lease = dev("lock_image", { image: texture }).value;
    const bytes = new Uint8Array(lease.pixels.pitch);
    bytes.set([0, 0, 0, 255, 128, 128, 128, 255]);
    dev("unlock_image", { image: texture, token: lease.token, pixels: { pitch: lease.pixels.pitch, bytes } });
    dev("set_texture", { slot: 0, texture });
    dev("set_fvf", { fvf: 0x142 });
    dev("set_render_state", { state: 22, value: 1 });
    dev("set_shader", { vertex: false, shader: dev("create_shader", { bytes: sampleShader }).value });
    const triangle = vertices(true);
    const view = new DataView(triangle.buffer);
    for (let i = 0; i < 3; i++) {
      view.setFloat32(i * 24 + 16, 0.5, true);
      view.setFloat32(i * 24 + 20, 0.5, true);
    }
    // A midpoint sample decodes the two texels before filtering. The write then encodes the linear result.
    for (const [read, write, expected] of [[false, false, 64], [true, false, 28], [true, true, 92], [false, true, 137]]) {
      dev("set_sampler_state", { slot: 0, sampler: {
        address_u: 3, address_v: 3, min_filter: 2, mag_filter: 2, mip_filter: 0, srgb_texture: read,
      } });
      dev("set_render_state", { state: 194, value: Number(write) });
      dev("begin_scene");
      dev("draw_up", { primitive: "triangle_list", primitive_count: 1, stride: 24, bytes: triangle });
      dev("end_scene");
      const actual = pixel(await session.readbackDeviceSurface(device, target, 0), 8, 8);
      check(actual.every(c => Math.abs(c - expected) <= 1), "sRGB " + [sampleCount, read, write, expected, actual]);
    }
  } finally { session.free(); }
}

async function verifyClipPlanes(version) {
  const session = await createSession();
  try {
    const { device, dev } = calls(session, version);
    const surface = dev("back_buffer").value;
    dev("set_fvf", { fvf: 0x42 });
    dev("set_render_state", { state: 22, value: 1 });
    dev("set_clip_plane", { index: 5, equation: [1, 0, 0, .25] });
    const saved = dev("capture_state").value;
    dev("set_clip_plane", { index: 5, equation: [0, 0, 0, 0] });
    dev("apply_state", { block: saved });
    check(dev("get_clip_plane", { index: 5 }).value[3] === .25, "clip plane capture");
    for (const mask of [32, 0]) {
      dev("set_render_state", { state: 152, value: mask });
      dev("clear", { color: 0xff0000ff });
      dev("begin_scene");
      dev("draw_up", { primitive: "triangle_list", primitive_count: 1, stride: 16, bytes: vertices() });
      dev("end_scene");
      const image = await session.readbackDeviceSurface(device, surface, 0);
      check(pixel(image, 8, 8).join() === (mask ? "255,0,0" : "0,255,0"), version + " clipped side");
      check(pixel(image, 18, 8).join() === "0,255,0", version + " retained side");
    }
  } finally { session.free(); }
}

async function verifyFog(version) {
  const session = await createSession();
  try {
    const {device,dev} = calls(session, version);
    const surface = dev("back_buffer").value;
    dev("set_fvf", { fvf: 0x42 });
    const state = (state, value) => dev("set_render_state", {state,value});
    state(22,1);
    state(28,1);
    state(34,0xff0000ff);
    for (const [table, vertex] of [[3,0],[0,3],[3,2]]) {
      state(35,table);
      state(140,vertex);
      dev("clear", {color:0xff000000});
      dev("begin_scene");
      dev("draw_up", {primitive:"triangle_list",primitive_count:1,stride:16,bytes:vertices()});
      dev("end_scene");
      const image=await session.readbackDeviceSurface(device,surface,0);
      const [b,g,r]=pixel(image,8,8);
      check(Math.abs(b-64)<=1 && Math.abs(g-191)<=1 && r===0, version+" fog "+[b,g,r]);
    }
  } finally {session.free();}
}

async function verifyAlphaTest(version) {
  const session = await createSession();
  try {
    const { device, dev } = calls(session, version);
    dev("set_render_state", { state: 22, value: 1 });
    dev("set_fvf", { fvf: 0x42 });
    const bytes = vertices();
    for (const offset of [15, 31, 47]) bytes[offset] = 127;
    const surface = dev("back_buffer").value;
    dev("set_render_state", { state: 15, value: 1 });
    dev("set_render_state", { state: 25, value: 7 }); // GREATER_EQUAL
    for (const [reference, expected] of [[128, "255,0,0"], [127, "0,255,0"]]) {
      dev("set_render_state", { state: 24, value: reference });
      dev("clear", { color: 0xff0000ff });
      dev("begin_scene");
      dev("draw_up", { primitive: "triangle_list", primitive_count: 1, stride: 16, bytes });
      dev("end_scene");
      const rendered = await session.readbackDeviceSurface(device, surface, 0);
      check(pixel(rendered, 8, 8).join() === expected, version + ": alpha comparison at " + reference);
    }
  } finally {
    session.free();
  }
}

async function verifyMrt(session, call, factory, dev, d3d9) {
  const caps = call("caps", { factory, adapter: 0 }).value;
  const shader = dev("create_shader", { bytes: words([
    0xffff0200,
    0x05000051, 0xa00f0000, 0x3f800000, 0, 0, 0x3f800000,
    ...[0, 1, 2, 3].flatMap((slot) => [0x02000001, 0x800f0800 + slot, 0xa0e40000]),
    0xffff,
  ]) }).value;
  dev("set_shader", { shader, vertex: false });
  for (let slot = 1; slot < 4; slot += 1) {
    const target = dev("create_image", {
      spec: { desc: presentation, pool: "default", usage: 1, surface: true },
    }).value;
    dev("set_render_target", { slot, target });
  }
  draw(dev);
  session.flush();
  const before = session.stats();
  const samples = await countSamples(d3d9, () => {
    dev("begin_scene");
    const code = resultCode(() => triangle(dev));
    dev("end_scene");
    const allowed = caps.max_occlusion_render_targets >= 4;
    check(code === (allowed ? 0 : 0x8876086a), `occlusion with four outputs returned ${code}`);
  });
  if (caps.max_occlusion_render_targets < 4) {
    check(samples === 0 && session.stats().draws === before.draws,
      "rejected occlusion with four outputs changed the command stream");
  } else {
    check(samples > 0, "the adapter advertises occlusion with four outputs and must count them");
  }
  draw(dev);
  session.flush();
}

async function verifyStretch(session, device, dev, d3d9) {
  const surface = (width) => dev("create_image", {
    spec: { desc: { width, height: 1, format: "xrgb8888" }, pool: "default", usage: 1, surface: true },
  }).value;
  const source = surface(2);
  const target = surface(1);
  d3d9("color_fill", { target: source, rect: { left: 0, top: 0, right: 1, bottom: 1 }, color: 0xffff0000 });
  d3d9("color_fill", { target: source, rect: { left: 1, top: 0, right: 2, bottom: 1 }, color: 0xff00ff00 });
  const stats = session.stats();
  d3d9("stretch_rect", { source, target, filter: 2 });
  session.flush();
  check(session.stats().readbacks === stats.readbacks, "linear StretchRect unexpectedly reads back");
  const result = await session.readbackDeviceSurface(device, target, 0);
  const [blue, green, red] = pixel(result, 0, 0);
  check(blue === 0 && Math.abs(green - 128) <= 1 && Math.abs(red - 128) <= 1,
    `linear StretchRect should average red and green, got ${[blue, green, red]}`);
}

async function verifyWarmMaterials() {
  const session = await createSession();
  try {
    const { device, dev } = calls(session, "d3d9");
    const back = dev("back_buffer").value;
    const vertex = upload(dev, "vertex", vertices(true));
    const index = upload(dev, "index16", new Uint8Array([0, 0, 1, 0, 2, 0]));
    dev("set_stream_source", { slot: 0, source: { buffer: vertex, offset: 0, stride: 24 } });
    dev("set_indices", { buffer: index });
    dev("set_fvf", { fvf: 0x142 });
    dev("set_render_state", { state: 22, value: 1 });
    const shader = dev("create_shader", { bytes: sampleShader }).value;
    dev("set_shader", { shader, vertex: false });
    const textures = [];
    for (const color of [[0, 0, 255, 255], [0, 255, 0, 255]]) {
      const image = dev("create_image", {
        spec: { desc: { width: 1, height: 1, format: "argb8888" }, pool: "managed" },
      }).value;
      const lease = dev("lock_image", { image }).value;
      const bytes = new Uint8Array(lease.pixels.pitch);
      bytes.set(color);
      dev("unlock_image", { image, token: lease.token, pixels: { pitch: lease.pixels.pitch, bytes } });
      textures.push(image);
      dev("set_texture", { slot: 0, texture: image });
      draw(dev);
    }
    session.flush();
    const before = session.stats();
    check(before.programPipelineBuilds === 1n && before.programBindGroupBuilds === 2n,
      "two warm materials should use one pipeline and two bind groups");
    const prepare = [];
    const submit = [];
    for (let frame = 0; frame < 100; frame += 1) {
      const start = performance.now();
      dev("begin_scene");
      for (let index = 0; index < 100; index += 1) {
        dev("set_texture", { slot: 0, texture: textures[index % 2] });
        triangle(dev);
      }
      dev("end_scene");
      const recorded = performance.now();
      session.flush();
      prepare.push(recorded - start);
      submit.push(performance.now() - recorded);
    }
    const after = session.stats();
    check(after.draws - before.draws === 10_000n, "alternating workload did not record all draws");
    check(after.programRenderPasses - before.programRenderPasses === 100n,
      "each group of 100 compatible draws should use a single render pass");
    for (const counter of ["bufferUploads", "uploads", "programPipelineBuilds", "programBindGroupBuilds", "readbacks"]) {
      check(after[counter] === before[counter], `alternating warm draws changed ${counter}`);
    }
    const result = await session.readbackDeviceSurface(device, back, 0);
    check(pixel(result, 8, 8).join() === "0,255,0", "the second material must win each pair");
    const boundary = session.stats().programRenderPasses;
    dev("set_texture", { slot: 0, texture: textures[0] });
    draw(dev);
    draw(dev);
    dev("clear", { color: 0xff0000ff });
    dev("set_texture", { slot: 0, texture: textures[1] });
    draw(dev);
    draw(dev);
    const split = await session.readbackDeviceSurface(device, back, 0);
    check(session.stats().programRenderPasses - boundary === 2n,
      "an intervening clear must split compatible draw groups");
    check(pixel(split, 8, 8).join() === "0,255,0" && pixel(split, 28, 29).join() === "255,0,0",
      "pass batching must preserve the order of draws, clear, and readback");
    dev("set_shader", { shader: null, vertex: false });
    for (const slot of [0, 1]) {
      dev("set_texture", { slot: 0, texture: textures[slot] });
      draw(dev);
      const fixed = await session.readbackDeviceSurface(device, back, 0);
      const expected = slot === 0 ? "0,0,0" : "0,255,0";
      check(pixel(fixed, 8, 8).join() === expected,
        "fixed stage zero must modulate the bound texture by diffuse vertex color");
    }
    const p95 = (data) => data.sort((a, b) => a - b)[94].toFixed(2);
    return `10,000 alternating draws, p95 per 100 draws ${p95(prepare)} ms prepare, ${p95(submit)} ms submit`;
  } finally {
    session.free();
  }
}

async function verifyOpaqueTextureAlpha() {
  const session = await createSession();
  try {
    const { device, dev } = calls(session, "d3d9");
    const back = dev("back_buffer").value;
    const vertex = upload(dev, "vertex", vertices(true));
    const index = upload(dev, "index16", new Uint8Array([0, 0, 1, 0, 2, 0]));
    dev("set_stream_source", { slot: 0, source: { buffer: vertex, offset: 0, stride: 24 } });
    dev("set_indices", { buffer: index });
    dev("set_fvf", { fvf: 0x142 });
    dev("set_render_state", { state: 22, value: 1 });
    const shader = dev("create_shader", { bytes: words([
      0xffff0200,
      0x0200001f, 0x80000000, 0xb00f0000, // dcl t0
      0x0200001f, 0x90000000, 0xa00f0800, // dcl_2d s0
      0x03000042, 0x800f0000, 0xb0e40000, 0xa0e40800, // texld r0, t0, s0
      0x02000001, 0x800f0001, 0x80ff0000, // mov r1, r0.aaaa
      0x02000001, 0x800f0800, 0x80e40001, // mov oC0, r1
      0xffff,
    ]) }).value;
    dev("set_shader", { shader, vertex: false });
    const textures = [];
    for (const format of ["argb8888", "xrgb8888"]) {
      const image = dev("create_image", {
        spec: { desc: { width: 1, height: 1, format }, pool: "managed" },
      }).value;
      const lease = dev("lock_image", { image }).value;
      const pitch = lease.pixels.pitch;
      dev("unlock_image", { image, token: lease.token, pixels: { pitch, bytes: new Uint8Array(pitch) } });
      textures.push(image);
    }
    for (const slot of [0, 1, 0]) {
      dev("set_texture", { slot: 0, texture: textures[slot] });
      draw(dev);
      const read = await session.readbackDeviceSurface(device, back, 0);
      const expected = slot === 1 ? "255,255,255" : "0,0,0";
      check(pixel(read, 8, 8).join() === expected,
        `texture sampled alpha must match ${slot === 1 ? "opaque XRGB" : "transparent ARGB"}`);
    }
    check(session.stats().programPipelineBuilds === 2n,
      "changing texture alpha format must specialize once for each format");
  } finally {
    session.free();
  }
}

async function verifyPhysicalLoss() {
  const adapter = await navigator.gpu.requestAdapter();
  const prototype = Object.getPrototypeOf(adapter);
  const original = prototype.requestDevice;
  let raw;
  prototype.requestDevice = async function (...args) {
    raw = await original.apply(this, args);
    return raw;
  };
  let session;
  try {
    const retired = await createSession();
    const released = raw.lost;
    retired.free();
    check((await released).reason === "destroyed", "free must release the underlying GPUDevice");
    session = await createSession();
  } finally {
    prototype.requestDevice = original;
  }
  try {
    const base = calls(session, "d3d9");
    const extended = calls(session, "d3d9_ex");
    check(raw, "test could not capture the GPUDevice");
    raw.destroy();
    await raw.lost;
    check(resultCode(() => base.d3d9("test_cooperative_level")) === 0x88760868,
      "loss must surface as DEVICELOST in Direct3D 9");
    check(resultCode(() => extended.ex("check_device_state")) === 0x88760870,
      "permanent loss must surface as DEVICEREMOVED in Direct3D 9Ex");
    check(resultCode(() => extended.ex("present_ex")) === 0x88760870,
      "permanent loss must reject new 9Ex presents");
    check(base.dev("device_status").value === "lost", "base device status survived loss");
    check(extended.dev("device_status").value === "removed", "Ex device status survived loss");
    check(base.call("release", { handle: base.device }).value === 0,
      "base device references should remain releasable after loss");
    check(extended.call("release", { handle: extended.device }).value === 0,
      "Ex device references should remain releasable after loss");
  } finally {
    session.free();
  }
}

async function verifyEx() {
  const canvas = new OffscreenCanvas(32, 32);
  const session = await createSession(canvas);
  try {
    const { device, dev, ex } = calls(session, "d3d9_ex", {
      ...presentation, swap_effect: "flip_ex", back_buffer_count: 2,
    });
    ex("set_maximum_frame_latency", { frames: 1 });
    dev("clear", { color: 0xff112233 });
    ex("present_ex");
    dev("clear", { color: 0xff00ff00 });
    let nonblocking;
    try {
      ex("present_ex", { flags: 1 });
    } catch (error) {
      nonblocking = error.hresult;
    }
    check(nonblocking === 0x8876021c, "9Ex should report a full nonblocking queue");
    const waiting = session.dispatchDirect3dDevice({ op: "d3d9_ex", request: { op: "present_ex", device } });
    check(waiting instanceof Promise, "9Ex wait must yield the browser thread");
    await waiting;
    check(ex("get_last_present_count").value === 2n, "9Ex accepted count changed on failed present");
    check(session.stats().presents === 2n, "9Ex should submit two WebGPU presents");
    const image = await createImageBitmap(canvas);
    try {
      const snapshot = new OffscreenCanvas(32, 32).getContext("2d");
      snapshot.drawImage(image, 0, 0);
      check([...snapshot.getImageData(8, 8, 1, 1).data].join() === "0,255,0,255",
        "9Ex did not present the second buffer to the browser canvas");
    } finally {
      image.close();
    }
    const time = performance.now();
    const vblank = session.dispatchDirect3dDevice({
      op: "d3d9_ex", request: { op: "wait_for_v_blank", device, now_ns: 0n },
    });
    check(vblank instanceof Promise, "9Ex vblank must yield the browser thread");
    check((await vblank).value.value > 0n && performance.now() - time >= 10,
      "9Ex vblank did not wait for the virtual timeline");
    dev("clear", { color: 0xffff0000 });
    ex("present_ex", { flags: 0x100 });
    dev("clear", { color: 0xff0000ff });
    ex("present_ex", { flags: 0x101 });
    check(ex("get_last_present_count").value === 4n, "both immediate flips must be accepted");
    session.flush();
    check(session.stats().presents === 3n, "queued consecutive immediate flips should display only the last frame");
    const latest = await createImageBitmap(canvas);
    try {
      const context = new OffscreenCanvas(32, 32).getContext("2d");
      context.drawImage(latest, 0, 0);
      check(context.getImageData(8, 8, 1, 1).data.join() === "0,0,255,255", "the most recent immediate frame must reach the canvas");
    } finally { latest.close(); }
    const extra = dev("create_additional_swap_chain", { presentation }).value;
    const identity = dev("get_gamma_ramp", { chain: extra }).value;
    check(identity[64].join() === "16448,16448,16448", "additional chain identity gamma");
    const gamma = identity.map(([r, g, b]) => [r, 0, 65535 - b]);
    dev("set_gamma_ramp", { entries: gamma });
    check(dev("get_gamma_ramp").value[64].join() === "16448,0,49087", "primary ramp getter");
    check(dev("get_gamma_ramp", { chain: extra }).value[64].join() === identity[64].join(), "primary gamma must stay on its own chain");
    dev("clear", { color: 0xff404040 });
    await session.dispatchDirect3dDevice({ op: "d3d9_ex", request: { op: "present_ex", device, flags: 2 } });
    session.flush();
    const corrected = await createImageBitmap(canvas);
    try {
      const context = new OffscreenCanvas(32, 32).getContext("2d");
      context.drawImage(corrected, 0, 0);
      check(context.getImageData(8, 8, 1, 1).data.join() === "137,0,118,255", "linear to sRGB conversion before the local gamma ramp");
    } finally { corrected.close(); }
  } finally {
    session.free();
  }
}

async function verifyMonoSampling(session, { dev, ex, device }) {
  const bytes = vertices(true);
  const data = new DataView(bytes.buffer);
  for (let vertex = 0; vertex < 3; vertex++) {
    data.setFloat32(vertex * 24 + 16, 0.5, true);
    data.setFloat32(vertex * 24 + 20, 0.5, true);
  }
  const buffer = upload(dev, "vertex", bytes);
  const indices = upload(dev, "index16", new Uint8Array([0, 0, 1, 0, 2, 0]));
  dev("set_stream_source", { slot: 0, source: { buffer, offset: 0, stride: 24 } });
  dev("set_indices", { buffer: indices });
  dev("set_fvf", { fvf: 0x142 });
  dev("set_render_state", { state: 22, value: 1 });
  const shader = dev("create_shader", { bytes: sampleShader }).value;
  dev("set_shader", { shader, vertex: false });
  const texture = dev("create_image", { spec: {
    desc: { width: 1, height: 1, format: "a1" }, pool: "default", lockable: true,
  } }).value;
  const lock = dev("lock_image", { image: texture }).value;
  lock.pixels.bytes[0] = 0x80;
  dev("unlock_image", { image: texture, token: lock.token, pixels: lock.pixels });
  dev("set_texture", { slot: 0, texture });
  dev("set_sampler_state", { slot: 0, sampler: {
    address_u: 4, address_v: 4, min_filter: 8, mag_filter: 8, mip_filter: 0,
  } });
  const back = dev("back_buffer").value;
  for (const width of [1, 3]) {
    ex("set_convolution_mono_kernel", { width, height: 1, rows: null, columns: null });
    draw(dev);
    const output = await session.readbackDeviceSurface(device, back, 0);
    check(pixel(output, 8, 8).every(value => value === 255 / width),
      `monochrome convolution ${width}x1 did not include the zero border`);
  }
  const indexed = dev("create_image", { spec: {
    desc: { width: 2, height: 1, format: "indexed8" }, pool: "default", lockable: true,
  } }).value;
  const indicesLock = dev("lock_image", { image: indexed }).value;
  indicesLock.pixels.bytes.set([2, 9]);
  dev("unlock_image", { image: indexed, token: indicesLock.token, pixels: indicesLock.pixels });
  dev("set_sampler_state", { slot: 0, sampler: {
    address_u: 3, address_v: 3, min_filter: 2, mag_filter: 2, mip_filter: 0,
  } });
  dev("set_texture", { slot: 0, texture: indexed });
  const entries = dev("get_palette_entries", { index: 7 }).value;
  check(entries[2].join() === "255,255,255,255" && dev("get_current_texture_palette").value === 0, "default palette state");
  entries[2] = [255, 0, 0, 255];
  entries[9] = [0, 0, 255, 255];
  dev("set_palette_entries", { index: 7, entries });
  dev("begin_state_block");
  dev("set_current_texture_palette", { index: 7 });
  const block = dev("end_state_block").value;
  check(dev("get_current_texture_palette").value === 0, "recorded palette affected live state");
  dev("apply_state", { block });
  check(dev("get_current_texture_palette").value === 7, "state block did not select the palette");
  let blits;
  for (let iteration = 0; iteration < 3; iteration++) {
    if (iteration === 2) {
      entries[2] = [0, 255, 0, 255];
      dev("set_palette_entries", { index: 7, entries });
    }
    draw(dev);
    const sample = pixel(await session.readbackDeviceSurface(device, back, 0), 8, 8);
    const expected = iteration === 2 ? [128, 128, 0] : [128, 0, 128];
    check(sample.every((v, i) => Math.abs(v - expected[i]) <= 1), `palette-filtered pixel ${sample}`);
    const conversions = session.stats().blits;
    if (iteration === 1) check(conversions === blits, "steady palette caused another texture conversion");
    if (iteration === 2) check(conversions === blits + 1n, "changing the palette must convert its dependent image once");
    blits = conversions;
  }
}

async function verifySharedGeometry(session, writer, reader) {
  const shareBuffer = (buffer_type, bytes) => {
    const fields = { size: bytes.length, buffer_type, pool: "default" };
    const original = writer.ex("create_buffer_ex", { ...fields, shared: 0n }).value;
    const alias = reader.ex("create_buffer_ex", { ...fields, shared: original.shared }).value;
    check(resultCode(() => reader.dev("lock_buffer", { buffer: alias.resource })) === 0x8876086c,
      "an importing client cannot lock a shared buffer");
    const lock = writer.dev("lock_buffer", { buffer: original.resource }).value;
    writer.dev("unlock_buffer", { buffer: original.resource, token: lock.token, bytes });
    writer.call("release", { handle: original.resource });
    writer.ex("close_shared_handle", { shared: original.shared });
    check(resultCode(() => reader.ex("create_buffer_ex", { ...fields, shared: original.shared })) === 0x8876086c,
      "closing the shared token must prohibit further opens");
    return alias.resource;
  };
  const vb = shareBuffer("vertex", vertices());
  const ib = shareBuffer("index16", new Uint8Array([0,0,1,0,2,0]));
  reader.dev("set_stream_source", { slot: 0, source: { buffer: vb, stride: 16, offset: 0 } });
  reader.dev("set_indices", { buffer: ib });
  reader.dev("set_fvf", { fvf: 0x42 });
  reader.dev("set_render_state", { state: 22, value: 1 });
  draw(reader.dev);
  const pixels = await session.readbackDeviceSurface(reader.device, reader.dev("back_buffer").value, 0);
  check(pixel(pixels, 8, 8).join() === "0,255,0", "opened vertex and index bytes must survive releasing the writer");

  const image = { desc: { width: 2, height: 2, format: "argb8888" }, pool: "default", levels: 1 };
  for (const family of ["cube_texture", { volume_texture: { depth: 2 } }]) {
    const created = writer.ex("create_image_ex", { family, image, shared: 0n }).value;
    const imported = reader.ex("create_image_ex", { family, image, shared: created.shared }).value;
    check(resultCode(() => reader.ex("create_image_ex", { family: "texture", image, shared: created.shared })) === 0x8876086c,
      "a flat texture cannot open shared cube or volume storage");
    if (family === "cube_texture") {
      const face = (client, texture) => client.dev("texture", { request: { op: "cube_surface", texture, level: 0, face: 5 } }).value;
      writer.d3d9("color_fill", { target: face(writer, created.resource), color: 0xff557799 });
      const read = await session.readbackDeviceSurface(reader.device, face(reader, imported.resource), 0);
      check(pixel(read, 0, 0).join() === "153,119,85", "shared cube face contents");
    }
    writer.call("release", { handle: created.resource });
    writer.ex("close_shared_handle", { shared: created.shared });
  }
}

async function verifySharedBacking() {
  const session = await createSession();
  try {
    const writer = calls(session, "d3d9_ex");
    const reader = calls(session, "d3d9_ex");
    await verifySharedGeometry(session, writer, reader);
    await verifyDepthPlanes(writer);
    await verifyMonochrome(session, writer);
    await verifyMonoSampling(session, writer);
    const image = { desc: presentation, pool: "default" };
    const opened = writer.ex("create_image_ex", { family: "render_target", image, shared: 0n }).value;
    const alias = reader.ex("create_image_ex", { family: "render_target", image, shared: opened.shared }).value;
    check(opened.resource !== alias.resource, "shared views must have separate object handles");
    const before = session.stats();
    writer.d3d9("color_fill", { target: opened.resource, color: 0xff112233 });
    writer.call("release", { handle: opened.resource });
    writer.ex("close_shared_handle", { shared: opened.shared });
    session.flush();
    const submitted = session.stats();
    check(submitted.uploads === before.uploads && submitted.readbacks === before.readbacks,
      "same-session sharing unexpectedly staged pixels through the CPU");
    const pixels = await session.readbackDeviceSurface(reader.device, alias.resource, 0);
    check(pixel(pixels, 8, 8).join() === "51,34,17",
      "shared backing did not survive closing the writer's view and share handle");
  } finally {
    session.free();
  }
}

async function verifyTimestamps(d3d9, dev) {
  if (!d3d9("check_query_support", {kind: "timestamp"}).value) return;
  const query = (kind) => d3d9("create_query", {kind}).value;
  const start = query("timestamp");
  const end = query("timestamp");
  const frequency = query("timestamp_freq");
  const joint = query("timestamp_disjoint");
  const issue = (query, flags = 1) => d3d9("issue_query", {query, flags});
  const read = async (query, size) => {
    check(d3d9("get_query_data_size", {query}).value === size, "wrong GPU timer width");
    for (let attempt = 0; attempt < 300; attempt++) {
      const value = d3d9("get_query_data", {query, size, flags: 1}).value;
      if (value.hresult === 0) return value.data;
      await new Promise(resolve => setTimeout(resolve, 4));
    }
    throw new Error("GPU timer did not finish");
  };
  issue(joint, 2);
  issue(start);
  draw(dev);
  issue(end);
  issue(joint);
  issue(frequency);
  const [first, last, rate, disjoint] = await Promise.all([
    read(start, 8), read(end, 8), read(frequency, 8), read(joint, 4),
  ]);
  check(typeof first === "bigint" && typeof last === "bigint" && last > 0n && (disjoint===1 || last >= first),
    "timestamp queries did not preserve 64-bit GPU tick order");
  check(rate === 1_000_000_000n && (disjoint===0 || disjoint===1), "unexpected GPU timestamp frequency or discontinuity");
}

export async function verifyProgrammed() {
  const factories = await createSession();
  try {
    check(typeof Direct3DCreate8(factories, 120) === "bigint" && typeof Direct3DCreate8(factories, 220) === "bigint", "D3D8 SDK profiles");
    check(Direct3DCreate8(factories, 0) === null && Direct3DCreate9(factories, 0) === null, "failed base factory returns NULL");
    check(typeof Direct3DCreate9(factories) === "bigint" && typeof Direct3DCreate9Ex(factories) === "bigint", "base and Ex factories");
    check(resultCode(() => Direct3DCreate9Ex(factories, 0)) === 0x8876086a, "invalid Ex SDK HRESULT");
  } finally { factories.free(); }
  {
    const session=await createSession();
    try { await verifyLegacyShaderPixels(session,calls(session,"d3d8"),words); } finally {session.free();}
  }
  {
    const session=await createSession();
    try {await verifyModernShaderPixels(session,calls(session,"d3d9"),words);} finally {session.free();}
  }
  await verifyDraw("d3d8", false);
  await verifyDraw("d3d9", true);
  await verifyTextureStages();
  await verifyIndependentBlending();
  await verifySrgb(1);
  await verifySrgb(4);
  await verifyClipPlanes("d3d8");
  await verifyClipPlanes("d3d9");
  await verifyFog("d3d8");
  await verifyFog("d3d9");
  await verifyLights("d3d8");
  await verifyLights("d3d9");
  await verifyAlphaTest("d3d8");
  await verifyAlphaTest("d3d9");
  {
    const session = await createSession();
    try {
      const {device, dev, d3d9, call, factory} = calls(session, "d3d9", {...presentation, sample_count: 4, depth: "depth24_stencil8"});
      check(call("check_device_multisample_type", {factory, format:"xrgb8888",windowed:true,sample_type:4}).value === 1, "4x MSAA quality-level query");
      const buffer = upload(dev, "vertex", vertices());
      dev("set_stream_source", {slot:0,source:{buffer,offset:0,stride:16}});
      const index = upload(dev, "index16", new Uint8Array([0,0,1,0,2,0]));
      dev("set_indices",{buffer:index});
      dev("set_fvf",{fvf:0x42});
      dev("set_render_state",{state:22,value:1});
      await verifyMultisampling({session,device,dev,d3d9,draw,check,pixel,countSamples});
      await verifyTimestamps(d3d9, dev);
    } finally { session.free(); }
  }
  await verifyEx();
  await verifySharedBacking();
  await verifyOpaqueTextureAlpha();
  await verifyPhysicalLoss();
  const workload = await verifyWarmMaterials();
  return `Direct3D 8/9 programmable rendering, persistent buffers, occlusion and 9Ex presentation\n${workload}`;
}
