const TEXT_API = 0x10000000;

export async function verifyMonochrome(session, { dev, call, d3d9, device, factory }) {
  const check = (condition, message) => { if (!condition) throw new Error(message); };
  const desc = { width: 12, height: 2, format: "a1" };
  const caps = call("check_format", { factory, adapter: 0, format: "a1", usage: TEXT_API, pool: "default" });
  check(caps.value, "9Ex monochrome format missing");
  const texture = (pool, usage = 0) => {
    const handle = dev("create_image", { spec: { desc, pool, usage, lockable: true } }).value;
    return dev("surface_level", { texture: handle, level: 0 }).value;
  };
  const src = texture("default", TEXT_API);
  const gpu = texture("default");
  const system = texture("system_mem");
  const sourceLock = dev("lock_image", { image: src, level: 0 }).value;
  sourceLock.pixels.bytes.set([0xb2, 0x10, 0, 0, 0x49, 0x20, 0, 0]);
  dev("unlock_image", { image: src, level: 0, token: sourceLock.token, pixels: sourceLock.pixels });
  const descriptors = (words) => {
    const bytes = new Uint8Array(2 * words.length);
    const view = new DataView(bytes.buffer);
    words.forEach((v, i) => view.setUint16(i * 2, v, true));
    const buffer = dev("create_buffer", { size: bytes.length, buffer_type: "vertex", usage: TEXT_API, pool: "default" }).value;
    const lock = dev("lock_buffer", { buffer }).value;
    dev("unlock_buffer", { buffer, token: lock.token, bytes });
    return buffer;
  };
  const source_rects = descriptors([0, 0, 8, 1, 0, 1, 8, 1]);
  const destination_rects = descriptors([0, 0, 0, 0, 1, 0, 2, 0]);
  const single = descriptors([1, 0, 2, 0]);
  const failSecond = descriptors([0, 0, 0, 0, 2, 0, 2, 1]);
  const compose = (target, operation, dst, count, x_offset = 0) => call("d3d9_ex", {
    request: { op: "compose_rects", device, source: src, target, source_rects,
      destination_rects: dst, operation, count, x_offset, y_offset: 0 },
  });
  for (const target of [system, gpu]) {
    let failure;
    try { await compose(target, 1, failSecond, 2); } catch (err) { failure = err.hresult; }
    check(failure === 0x8876086c, "invalid glyph index must reject the entire list");
    const read = async () => {
      if (target === gpu) return (await session.readbackDeviceSurface(device, target, 0)).bytes;
      const lock = (await dev("lock_image", { image: target, level: 0, flags: 0x10 })).value;
      dev("unlock_image", { image: target, level: 0, token: lock.token });
      return lock.pixels.bytes;
    };
    check((await read()).every(x => x === 0), "invalid list partially wrote the destination");
    // Copy clipped B2 one pixel left, then copy 49 at x=1 in list order.
    await compose(target, 1, destination_rects, 2, -1);
    check((await read())[0] === 0x24 && (await read())[1] === 0x80, "clipped or overlapping A1 copy");
    await compose(target, 2, single, 1);
    check((await read())[0] === 0x36 && (await read())[1] === 0xc0, "A1 bitwise OR");
    await compose(target, 3, single, 1);
    check((await read())[0] === 0x12 && (await read())[1] === 0x40, "A1 bitwise AND");
    await compose(target, 4, single, 1);
    check((await read()).every(x => x === 0), "A1 bitwise NEG");
  }
  d3d9("color_fill", { target: src, color: 0xffffffff });
  const suspended = compose(system, 1, single, 1);
  check(suspended instanceof Promise, "a GPU-written A1 source must suspend a system-memory copy");
  await suspended;
  const updated = (await dev("lock_image", { image: system, flags: 0x10 })).value;
  check(updated.pixels.bytes[0] === 0x3f && updated.pixels.bytes[1] === 0xc0, "GPU glyph readback to system memory");
  dev("unlock_image", { image: system, token: updated.token });
}

export async function verifyDepthPlanes({ dev, ex, call, device }) {
  const check = (condition, message) => { if (!condition) throw new Error(message); };
  const surface = (format, depth = false) => ex("create_image_ex", {
    family: depth ? "depth_stencil" : "offscreen_plain", image: {
      desc: { width: 4, height: 2, format }, pool: depth ? "default" : "system_mem",
    },
  }).value.resource;
  const transfer = (source, target, args = {}) => call("d3d9", {
    request: { op: "update_surface", device, source, target, ...args },
  });
  const lock = (image, flags = 0) => dev("lock_image", { image, flags }).value;
  const unlock = (image, entry, written) => dev("unlock_image", {
    image, token: entry.token, pixels: written ? entry.pixels : undefined,
  });
  const packed = surface("depth24_stencil8", true);
  const depth = surface("depth16_lockable");
  const stencil = surface("stencil8_lockable");
  const result = surface("depth32_float_lockable");
  const ints = lock(depth);
  const view = new DataView(ints.pixels.bytes.buffer, ints.pixels.bytes.byteOffset);
  for (let y = 0; y < 2; y++) for (let x = 0; x < 4; x++)
    view.setUint16(y * ints.pixels.pitch + x * 2, 0x1111 * (x + y + 1), true);
  unlock(depth, ints, true);
  await transfer(depth, packed);
  const bytes = lock(stencil);
  bytes.pixels.bytes.set([1, 2, 3, 4], 0);
  bytes.pixels.bytes.set([8, 7, 6, 5], bytes.pixels.pitch);
  unlock(stencil, bytes, true);
  await transfer(stencil, packed);
  const partial = { source_rect: { left: 0, top: 0, right: 2, bottom: 1 }, destination: { x: 1, y: 1 } };
  await transfer(depth, packed, partial);
  await transfer(stencil, packed, partial);
  await transfer(packed, result);
  await transfer(packed, stencil);
  const floats = lock(result, 0x10);
  const floatView = new DataView(floats.pixels.bytes.buffer, floats.pixels.bytes.byteOffset);
  const zs = [1, 2, 3, 4, 2, 1, 2, 5];
  for (let i = 0; i < zs.length; i++) {
    const value = floatView.getFloat32(Math.floor(i / 4) * floats.pixels.pitch + (i % 4) * 4, true);
    check(Math.abs(value - zs[i] / 15) < 0.000001, `depth plane texel ${i} = ${value}`);
  }
  unlock(result, floats, false);
  const read = lock(stencil, 0x10);
  check([...read.pixels.bytes.slice(0, 4)].join() === "1,2,3,4", "stencil plane first row");
  check([...read.pixels.bytes.slice(read.pixels.pitch, read.pixels.pitch + 4)].join() === "8,1,2,5", "stencil plane partial copy");
  unlock(stencil, read, false);
  for (const [a, b] of [[depth, result], [stencil, surface("depth16", true)]]) {
    let hr;
    try { await transfer(a, b); } catch (error) { hr = error.hresult; }
    check(hr === 0x8876086c, "invalid depth/stencil transfer accepted");
  }
}
