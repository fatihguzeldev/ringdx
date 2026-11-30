import { createSession } from "../index.js";

const frames = 1000;
const textUsage = 0x10000000;
function percentiles(samples) {
  const sorted = [...samples].sort((a, b) => a - b);
  const value = p => +sorted[Math.ceil(sorted.length * p) - 1].toFixed(3);
  return { median: value(0.5), p95: value(0.95), p99: value(0.99) };
}

function gpuTimer(client) {
  const d9 = (op, args = {}) => client.call("d3d9", {request: {op, device: client.device, ...args}}).value.value;
  const query = kind => d9("create_query", {kind});
  const timed = d9("check_query_support", {kind: "timestamp"});
  const start = timed && query("timestamp"), end = timed && query("timestamp");
  const fence = query("event");
  const issue = query => d9("issue_query", {query, flags: 1});
  const read = async (query, size) => {
    const deadline = performance.now() + 10000;
    do {
      const value = d9("get_query_data", {query, size, flags: 1});
      if (value.hresult === 0) return value.data;
      await new Promise(resolve => setTimeout(resolve, 1));
    } while (performance.now() < deadline);
    throw new Error("GPU benchmark fence timed out");
  };
  return {
    start() { if (timed) issue(start); },
    async finish() {
      if (timed) issue(end);
      issue(fence);
      const drain = performance.now();
      await read(fence, 4);
      const queueDrainMs = performance.now() - drain;
      let gpuSpanMs = null;
      if (timed) {
        const [first, last] = await Promise.all([read(start, 8), read(end, 8)]);
        gpuSpanMs = Number(last - first) / 1e6;
      }
      return { queueDrainMs, gpuSpanMs };
    },
  };
}

function createDevice(session, parameters) {
  const call = (op, args) => session.dispatchDirect3dDevice({ op, ...args });
  const factory = call("create_factory", { version: "d3d9_ex" }).value;
  const device = call("create_device", { factory, creation: {behavior_flags: 0x4040}, presentation: parameters }).value;
  const dev = (op, args) => call(op, { device, ...args });
  const ex = (op, args) => call("d3d9_ex", { request: { op, device, ...args } });
  return { call, dev, ex, device };
}

function makeGlyphTransfer(writer, reader, session) {
  const image = { desc: { width: 64, height: 16, format: "a1" }, pool: "default", usage: textUsage };
  const initialBytes = session.stats().liveResourceBytes;
  const create = writer.ex("create_image_ex", { family: "texture", image, shared: 0n }).value.value;
  const writerBytes = session.stats().liveResourceBytes;
  const open = reader.ex("create_image_ex", { family: "texture", image, shared: create.shared }).value.value;
  if (writerBytes <= initialBytes || session.stats().liveResourceBytes !== writerBytes)
    throw new Error("opening a shared image changed its backing allocation");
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

async function measure(width, height, latency, swapEffect, compose, repetition) {
  const session = await createSession(new OffscreenCanvas(width, height));
  try {
    const parameters = { width, height, format: "xrgb8888", swap_effect: swapEffect,
      back_buffer_count: swapEffect === "copy" ? 1 : 3, windowed: true };
    const writer = createDevice(session, parameters);
    writer.ex("set_maximum_frame_latency", { frames: latency });
    const transfer = compose && makeGlyphTransfer(writer,
      createDevice(session, { width: 64, height: 16, format: "xrgb8888" }), session);
    const timer = gpuTimer(writer);
    const prepare = [];
    const accept = [];
    const frameTimes = [];
    let peakQueue = 0;
    let peakLiveResourceBytes = 0;
    let suspended = 0;
    let before;
    const warmup = 120;
    for (let i = 0; i < frames + warmup; i++) {
      if (i === warmup) { before = session.stats(); timer.start(); }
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
        const stats = session.stats();
        peakQueue = Math.max(peakQueue, Number(stats.queuedPresents));
        peakLiveResourceBytes = Math.max(peakLiveResourceBytes, Number(stats.liveResourceBytes));
      }
    }
    const completion = await timer.finish();
    const after = session.stats();
    if (after.presents - before.presents !== BigInt(frames) || after.readbacks !== before.readbacks ||
        after.uploadBytes !== before.uploadBytes || after.bufferUploadBytes !== before.bufferUploadBytes ||
        after.readbackBytes !== before.readbackBytes || after.resolveBytes !== before.resolveBytes || peakQueue > latency) {
      throw new Error("unexpected queued frame count or steady-state data transfer");
    }
    let statistics;
    try {
      const result = writer.ex("get_present_stats", {}).value.value;
      if (swapEffect !== "copy" || Object.values(result).some(value => value !== 0 && value !== 0n))
        throw new Error("unexpected windowed blit presentation statistics");
      statistics = "windowed-blit-zero";
    }
    catch (error) {
      if (swapEffect !== "flip_ex" || error.hresult !== 0x88760884) throw error;
      statistics = "disjoint";
    }
    return { width, height, latency, swapEffect, compose, frames, repetition, warmup, peakQueue, suspended,
      presentPrepareMs: percentiles(prepare), presentAcceptanceMs: percentiles(accept), cpuFrameMs: percentiles(frameTimes),
      ...completion, peakLiveResourceBytes, blits: Number(after.blits - before.blits),
      uploadBytes: Number(after.uploadBytes + after.bufferUploadBytes - before.uploadBytes - before.bufferUploadBytes),
      resolveBytes: Number(after.resolveBytes - before.resolveBytes), readbackBytes: Number(after.readbackBytes - before.readbackBytes),
      readbacks: Number(after.readbacks - before.readbacks), displayStats: statistics,
      samples: { presentPrepareMs: prepare, presentAcceptanceMs: accept, cpuFrameMs: frameTimes } };
  } finally { session.free(); }
}

export async function benchmarkPresents() {
  const scenario = Number(new URLSearchParams(location.search).get("case"));
  const repetition = Math.floor(scenario / 24) + 1;
  const width = Math.floor(scenario / 12) % 2 ? 2560 : 1920;
  const height = width === 1920 ? 1080 : 1440;
  const latency = Math.floor(scenario / 4) % 3 + 1;
  const compose = Math.floor(scenario / 2) % 2 === 1;
  const copyFirst = repetition % 2 === 0;
  const swap = (scenario % 2 === 1) !== copyFirst ? "copy" : "flip_ex";
  const row = await measure(width, height, latency, swap, compose, repetition);
  return JSON.stringify({userAgent: navigator.userAgent, row});
}
