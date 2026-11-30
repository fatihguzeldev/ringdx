import { createSession } from "../index.js";

const frames = 1000;
const textUsage = 0x10000000;
const p95 = samples => samples.sort((a, b) => a - b)[Math.ceil(samples.length * 0.95) - 1];

function createDevice(session, parameters) {
  const call = (op, args) => session.dispatchDirect3dDevice({ op, ...args });
  const factory = call("create_factory", { version: "d3d9_ex" }).value;
  const device = call("create_device", { factory, presentation: parameters }).value;
  const dev = (op, args) => call(op, { device, ...args });
  const ex = (op, args) => call("d3d9_ex", { request: { op, device, ...args } });
  return { call, dev, ex, device };
}

function makeGlyphTransfer(writer, reader) {
  const image = { desc: { width: 64, height: 16, format: "a1" }, pool: "default", usage: textUsage };
  const create = writer.ex("create_image_ex", { family: "texture", image, shared: 0n }).value.value;
  const open = reader.ex("create_image_ex", { family: "texture", image, shared: create.shared }).value.value;
  const input = writer.dev("create_image", { spec: image }).value;
  const surface = (device, texture) => device.dev("surface_level", { texture, level: 0 }).value;
  const glyph = surface(writer, input);
  const output = surface(writer, create.resource);
  const shared = surface(reader, open.resource);
  const consumerOutput = surface(reader, reader.dev("create_image", { spec: image }).value);
  writer.call("d3d9", { request: { op: "color_fill", device: writer.device, target: glyph, color: 0xffffffff } });
  const descriptors = (device, words) => {
    const buffer = device.dev("create_buffer", { size: 8, buffer_type: "vertex", pool: "default", usage: textUsage }).value;
    const lock = device.dev("lock_buffer", { buffer }).value;
    const bytes = new Uint8Array(8);
    words.forEach((word, i) => new DataView(bytes.buffer).setUint16(i * 2, word, true));
    device.dev("unlock_buffer", { buffer, token: lock.token, bytes });
    return buffer;
  };
  const batch = (device, source, target) => {
    const source_rects = descriptors(device, [0, 0, 8, 8]);
    const destination_rects = descriptors(device, [0, 0, 0, 0]);
    return x_offset => device.ex("compose_rects", { source, target, source_rects,
      destination_rects, count: 1, operation: 2, x_offset, y_offset: 0 });
  };
  const write = batch(writer, glyph, output);
  const consume = batch(reader, shared, consumerOutput);
  return frame => { write(frame % 8); consume(frame % 8); };
}

async function measure(width, height, latency, swapEffect, compose) {
  const session = await createSession(new OffscreenCanvas(width, height));
  try {
    const parameters = { width, height, format: "xrgb8888", swap_effect: swapEffect,
      back_buffer_count: swapEffect === "copy" ? 1 : 3, windowed: true };
    const writer = createDevice(session, parameters);
    writer.ex("set_maximum_frame_latency", { frames: latency });
    const transfer = compose && makeGlyphTransfer(writer,
      createDevice(session, { width: 64, height: 16, format: "xrgb8888" }));
    const prepare = [];
    const accept = [];
    const frameTimes = [];
    let peakQueue = 0;
    let suspended = 0;
    let before;
    const warmup = 20;
    for (let i = 0; i < frames + warmup; i++) {
      if (i === warmup) before = session.stats();
      const frameStart = performance.now();
      writer.dev("clear", { color: 0xff101010 + i });
      if (transfer) transfer(i);
      const start = performance.now();
      const confirmation = writer.ex("present_ex", {});
      const prepared = performance.now();
      if (confirmation instanceof Promise) {
        if (i >= warmup) suspended++;
        await confirmation;
      }
      if (i >= warmup) {
        const elapsed = performance.now() - start;
        frameTimes.push(performance.now() - frameStart);
        prepare.push(prepared - start);
        accept.push(elapsed);
        peakQueue = Math.max(peakQueue, Number(session.stats().queuedPresents));
      }
    }
    const after = session.stats();
    if (after.presents - before.presents !== BigInt(frames) || after.readbacks !== before.readbacks ||
        after.uploadBytes !== before.uploadBytes || peakQueue > latency) {
      throw new Error("unexpected queued frame count or steady-state data transfer");
    }
    let statistics;
    try { writer.ex("get_present_stats", {}); statistics = "available"; }
    catch (error) {
      if (error.hresult !== 0x88760884) throw error;
      statistics = "disjoint";
    }
    return { width, height, latency, swapEffect, compose, frames, peakQueue, suspended,
      presentPrepareP95Ms: +p95(prepare).toFixed(3), presentAcceptanceP95Ms: +p95(accept).toFixed(3),
      frameP95Ms: +p95(frameTimes).toFixed(3),
      blits: Number(after.blits - before.blits), uploadBytes: Number(after.uploadBytes - before.uploadBytes),
      readbacks: Number(after.readbacks - before.readbacks), displayStats: statistics };
  } finally { session.free(); }
}

export async function benchmarkPresents() {
  const rows = [];
  for (const [width, height] of [[1920, 1080], [2560, 1440]]) {
    for (const latency of [1, 2, 3]) {
      for (const swap of ["flip_ex", "copy"]) {
        for (const compose of [false, true]) {
          rows.push(await measure(width, height, latency, swap, compose));
        }
      }
    }
  }
  return JSON.stringify({ userAgent: navigator.userAgent, rows }, null, 2);
}
