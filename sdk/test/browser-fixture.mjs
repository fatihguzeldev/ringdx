function check(condition, message) {
  if (!condition) {
    throw new Error(message);
  }
}

export async function verifyShaders() {
  const adapter = await navigator.gpu?.requestAdapter();
  check(adapter, "the browser did not expose a WebGPU adapter");
  const device = await adapter.requestDevice();
  const modules = ["pixel", "clear", "blit", "draw", "present", "scale", "occlusion"];
  const sources = await Promise.all(modules.map(async (name) => {
    const response = await fetch(`../../src/webgpu/${name}.wgsl`);
    check(response.ok, `failed to fetch ${name}`);
    return response.text();
  }));
  const combiner = await (await fetch("../../src/webgpu/combine.wgsl")).text();
  const errors = [];
  for (let index = 0; index < modules.length; index += 1) {
    const shader = device.createShaderModule({
      label: modules[index],
      code: index === 0 || modules[index] === "occlusion" ? sources[index] : sources[0] + "\n" + (modules[index] === "draw" ? combiner : "") + "\n" + sources[index],
    });
    const messages = (await shader.getCompilationInfo()).messages;
    errors.push(...messages.filter((item) => item.type === "error").map((item) =>
      `${modules[index]}:${item.lineNum}:${item.linePos}: ${item.message}`));
  }
  check(errors.length === 0, errors.join("\n"));
  return "all fixed WGSL modules compiled";
}

export async function verifyInterop(canvas) {
  const { createSession } = await import("../index.js");
  const session = await createSession(canvas);
  try {
    const dd = (op, args = {}) => session.dispatchDirectDraw({ op, ...args });
    const d3d = (kind, args = {}) => session.dispatchDirect3d({ kind, ...args });
    const mode = { width: 32, height: 32, depth: 32, refresh_hz: 60 };
    dd("configure_modes", { modes: [mode], initial_mode: mode });
    const factory = dd("create_factory", { version: "v7" }).value.handle;
    dd("set_cooperative_level", { factory, window: 1n, flags: 0x11 });
    const front = dd("create_surface", {
      factory,
      desc: {
        width: 32, height: 32, format: "xrgb8888", caps: 0x2218, back_buffers: 1,
      },
    }).value.handle;
    const back = dd("attached_surface", { surface: front, version: "v7", caps: 4 }).value.handle;

    const lock = (await dd("lock", { surface: back, version: "v7", rect: null, flags: 0x20 })).value;
    const bytes = new Uint8Array(lock.pitch * 32);
    for (let offset = 0; offset < bytes.length; offset += 4) {
      bytes[offset + 1] = 255;
    }
    dd("unlock", {
      surface: back, version: "v7", selector: { kind: "rect", value: null },
      data: { pitch: lock.pitch, bytes },
    });

    const device = d3d("create_device", { target: back, version: "v7", class: "hal" }).value.handle;
    d3d("set_render_state", { device, state: 22, value: 1 });
    const triangle = new Uint8Array(60);
    const view = new DataView(triangle.buffer);
    const points = [[4, 4], [28, 4], [4, 28]];
    for (let index = 0; index < points.length; index += 1) {
      const [x, y] = points[index];
      view.setFloat32(index * 20, x, true);
      view.setFloat32(index * 20 + 4, y, true);
      view.setFloat32(index * 20 + 8, 0.5, true);
      view.setFloat32(index * 20 + 12, 1, true);
      view.setUint32(index * 20 + 16, 0xffff0000, true);
    }
    d3d("begin_scene", { device });
    d3d("draw_primitive", {
      device, primitive: 4, fvf: 68, count: 3, vertices: triangle,
    });
    d3d("end_scene", { device });

    canvas.width = 65535;
    let rejectedResize = false;
    try {
      dd("flip", { surface: front, version: "v7", target: null });
    } catch (error) {
      rejectedResize = error.hresult === 0x88760096;
    } finally {
      canvas.width = 32;
    }
    check(rejectedResize, "an oversized canvas must reject the flip with DDERR_INVALIDRECT");
    dd("flip", { surface: front, version: "v7", target: null });
    session.flush();
    const stats = session.stats();
    check(stats.draws === 1n && stats.presents === 1n && stats.readbacks === 0n,
      "shared 2d and 3d drawing must present without readback");

    const image = await session.readbackSurface(front);
    const rgb = (x, y) => [...image.bytes.slice(y * image.pitch + x * 4, y * image.pitch + x * 4 + 3)];
    check(rgb(8, 8).join(",") === "0,0,255", `unexpected triangle pixel ${rgb(8, 8)}`);
    check(rgb(30, 30).join(",") === "0,255,0", `unexpected surface pixel ${rgb(30, 30)}`);
    check(session.stats().readbacks === 1n, "only the explicit test readback should reach the CPU");

    const pixelRect = { left: 8, top: 8, right: 9, bottom: 9 };
    const pending = dd("lock", { surface: front, version: "v7", rect: pixelRect, flags: 0x10 });
    check(typeof pending.then === "function", "a GPU-written lock should suspend via a promise");
    const mapped = (await pending).value;
    check([...mapped.bytes.slice(0, 3)].join(",") === "0,0,255", "GPU-written lock pixel differs");
    dd("unlock", {
      surface: front, version: "v7", selector: { kind: "rect", value: pixelRect },
      data: null,
    });
    const stretchSource = dd("create_surface", {
      factory, desc: { width: 4, height: 1, format: "xrgb8888", caps: 0x40 },
    }).value.handle;
    const sourceLock = (await dd("lock", { surface: stretchSource, version: "v7", rect: null, flags: 0x20 })).value;
    const sourceBytes = new Uint8Array(sourceLock.pitch);
    sourceBytes.set([
      0, 0, 255, 0,
      0, 255, 0, 0,
      255, 0, 0, 0,
      0, 255, 255, 0,
    ]);
    dd("unlock", {
      surface: stretchSource, version: "v7", selector: { kind: "rect", value: null },
      data: { pitch: sourceLock.pitch, bytes: sourceBytes },
    });
    const clipper = dd("create_clipper").value;
    dd("set_clip_list", { clipper, rects: [{ left: 0, top: 0, right: 32, bottom: 1 }] });
    dd("set_clipper", { surface: front, clipper });
    dd("blit", {
      target: front,
      target_rect: { left: -2_000_000_000, top: 0, right: 32, bottom: 1 },
      source: stretchSource,
      source_rect: null,
    });
    const stretched = await session.readbackSurface(front);
    check([...stretched.bytes.slice(0, 3)].join(",") === "0,255,255",
      "clipped wide blit did not preserve the original source transform");

    const packed = dd("create_surface", {
      factory, desc: { width: 32, height: 32, format: "rgb565", caps: 0x2040 },
    }).value.handle;
    const packedDevice = d3d("create_device", { target: packed, version: "v7", class: "hal" }).value.handle;
    for (const [state, value] of [[22, 1], [27, 1], [19, 5], [20, 6]]) {
      d3d("set_render_state", { device: packedDevice, state, value });
    }
    const overlappingTriangles = new Uint8Array(triangle.length * 2);
    overlappingTriangles.set(triangle);
    overlappingTriangles.set(triangle, triangle.length);
    const overlapView = new DataView(overlappingTriangles.buffer);
    for (let offset = 16; offset < overlappingTriangles.length; offset += 20) {
      overlapView.setUint32(offset, 0x80ff0000, true);
    }
    d3d("begin_scene", { device: packedDevice });
    d3d("draw_primitive", {
      device: packedDevice, primitive: 4, fvf: 68, count: 6, vertices: overlappingTriangles,
    });
    d3d("end_scene", { device: packedDevice });
    const packedPixels = await session.readbackSurface(packed);
    const packedPixel = new DataView(packedPixels.bytes.buffer, packedPixels.bytes.byteOffset)
      .getUint16(8 * packedPixels.pitch + 8 * 2, true);
    check(packedPixel === (24 << 11), `overlapping packed blend produced 0x${packedPixel.toString(16)}`);
    const fill = (target, value) => dd("blit", {
      target, target_rect: null, source: null, source_rect: null,
      effects: { operation: { fill: value } },
    });
    const mipTexture = dd("create_surface", {
      factory,
      desc: { width: 16, height: 16, format: "xrgb8888", caps: 0x401008, mip_levels: 2 },
    }).value.handle;
    const coarseLevel = dd("attached_surface", {
      surface: mipTexture, version: "v7", caps: 0x400000,
    }).value.handle;
    fill(mipTexture, 0x0000ff00);
    fill(coarseLevel, 0x00ff0000);
    const textured = dd("create_surface", {
      factory, desc: { width: 32, height: 32, format: "xrgb8888", caps: 0x2040 },
    }).value.handle;
    const depth = dd("create_surface", {
      factory, desc: { width: 32, height: 32, format: "depth24_stencil8", caps: 0x20000 },
    }).value.handle;
    dd("attach_surface", { parent: textured, child: depth });
    const texturedDevice = d3d("create_device", { target: textured, version: "v7", class: "hal" }).value.handle;
    d3d("set_render_state", { device: texturedDevice, state: 22, value: 1 });
    d3d("set_render_state", { device: texturedDevice, state: 7, value: 1 });
    d3d("set_texture", { device: texturedDevice, stage: 0, texture: mipTexture });
    d3d("set_texture_stage_state", { device: texturedDevice, stage: 0, state: 18, value: 2 });
    const texturedVertices = new Uint8Array(84);
    const texturedView = new DataView(texturedVertices.buffer);
    for (let index = 0; index < 3; index += 1) {
      const base = index * 28;
      texturedVertices.set(triangle.subarray(index * 20, index * 20 + 20), base);
      texturedView.setUint32(base + 16, 0xffffffff, true);
      texturedView.setFloat32(base + 20, index === 1 ? 256 : 0, true);
      texturedView.setFloat32(base + 24, index === 2 ? 256 : 0, true);
    }
    async function drawSampled() {
      d3d("clear", {
        device: texturedDevice, rectangles: [{ left: 1, top: 1, right: 31, bottom: 31 }],
        color: 0xff000000, depth: 1, stencil: 3,
      });
      d3d("begin_scene", { device: texturedDevice });
      d3d("draw_primitive", {
        device: texturedDevice, primitive: 4, fvf: 0x144, count: 3, vertices: texturedVertices,
      });
      d3d("end_scene", { device: texturedDevice });
      const pixelData = await session.readbackSurface(textured);
      const offset = pixelData.pitch * 8 + 32;
      return [...pixelData.bytes.slice(offset, offset + 3)].join(",");
    }
    const coarse = await drawSampled();
    check(coarse === "0,0,255", `native sampler did not use coarse mip after partial depth/stencil clear: ${coarse}`);
    fill(coarseLevel, 0x000000ff);
    const modifiedMip = await drawSampled();
    check(modifiedMip === "255,0,0", `modified mip reused stale GPU backing: ${modifiedMip}`);

    const windowedFactory = dd("create_factory", { version: "v7" }).value.handle;
    dd("set_cooperative_level", { factory: windowedFactory, window: 2n, flags: 0x8 });
    const single = dd("create_surface", {
      factory: windowedFactory,
      desc: { width: 32, height: 32, format: "xrgb8888", caps: 0x200 },
    }).value.handle;
    const frames = session.stats().presents;
    fill(single, 0x00ff00ff);
    for (let attempt = 0; attempt < 5 && session.stats().presents === frames; attempt += 1) {
      await new Promise(requestAnimationFrame);
    }
    check(session.stats().presents === frames + 1n, "a single-buffer primary write must present automatically");
    const automatic = await session.readbackSurface(single);
    check([...automatic.bytes.slice(0, 3)].join(",") === "255,0,255", "incorrect automatic primary pixels");

    return "DirectDraw / Direct3D frame, async lock, wide clipped blit, ordered RGB565 blend, mip revisions, partial depth/stencil clear, resize and automatic primary presentation passed";
  } finally {
    session.free();
  }
}
