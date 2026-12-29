import { verifyCanvasRange } from "./canvas_range.mjs";
import { CodecBridge } from "./codec.mjs";

function source({ width, height }, luma, timestamp) {
  const pixels = width * height;
  const bytes = new Uint8Array(pixels * 1.5);
  bytes.fill(luma, 0, pixels);
  bytes.fill(128, pixels);
  return new VideoFrame(bytes, {
    format: "I420", codedWidth: width, codedHeight: height, timestamp,
    duration: 33333,
    colorSpace: { matrix: "smpte170m", primaries: "smpte170m", transfer: "bt709", fullRange: false },
  });
}

function gray({ data, layout, width, height, fullRange, format }) {
  const step = format === "BGRX" ? 4 : 1;
  let sum = 0;
  for (let y = 0; y < height; y++) {
    const start = layout[0].offset + y * layout[0].stride;
    for (let x = 0; x < width; x++) sum += data[start + x * step];
  }
  const code = sum / (width * height);
  return fullRange ? code : (code - 16) * 255 / 219;
}

async function rejected(operation, name) {
  const error = await operation.then(() => undefined, e => e);
  if (error?.name !== name) throw Error(`Expected codec ${name}, got ${error}`);
}

// Compare the frame captured from DXGI and the subsequently decoded, lossy
// result independently. Sample every column before encoding and interior
// points after encoding to allow chroma subsampling at the dirty boundaries.
function expectedPixel(decoded, index, x) {
  const width = decoded[0].width;
  const source = index === 2 && x < width / 4 ? 1 : index === 1 && x < width / 2 ? 0 : index;
  const g = gray(decoded[source]) / 2;
  return [source === 1 ? g + 127.5 : g, g, g];
}

function decodedPixel(frame, x, y) {
  const { data, layout, format, bt709, fullRange } = frame;
  const [luma, u, v] = layout;
  if (format === "BGRX") {
    const i = luma.offset + y * luma.stride + 4 * x;
    return [data[i + 2], data[i + 1], data[i]];
  }
  const code = data[luma.offset + y * luma.stride + x];
  const base = u.offset + (y >> 1) * u.stride;
  const planar = format === "I420";
  const cb = data[base + (planar ? x >> 1 : x & ~1)];
  const cr = data[planar ? v.offset + (y >> 1) * v.stride + (x >> 1) : base + (x | 1)];
  const a = fullRange ? code : (code - 16) * 255 / 219;
  const b = (cb - 128) * (fullRange ? 1 : 255 / 224);
  const c = (cr - 128) * (fullRange ? 1 : 255 / 224);
  return bt709
    ? [a + 1.5748 * c, a - 0.187324 * b - 0.468124 * c, a + 1.8556 * b]
    : [a + 1.402 * c, a - 0.344136 * b - 0.714136 * c, a + 1.772 * b];
}

function checkPixels(frame, decoded, index, encoded) {
  const { width, height } = decoded[0];
  let rgba;
  if (!encoded) {
    const output = new OffscreenCanvas(width, height).getContext("2d");
    output.drawImage(frame, 0, 0);
    rgba = output.getImageData(0, 0, width, height).data;
  }
  let maxError = 0;
  for (let x = encoded ? 4 : 0; x < width; x += encoded ? 8 : 1) {
    const expected = expectedPixel(decoded, index, x);
    for (let y = encoded ? 4 : 0; y < height; y += encoded ? 8 : 1) {
      const offset = (y * width + x) * 4;
      const actual = encoded ? decodedPixel(frame, x, y) : rgba.subarray(offset, offset + 3);
      const error = Math.max(...expected.map((v, i) => Math.abs(v - actual[i])));
      if (!(error <= (encoded ? 17 : 4)))
        throw Error(`${encoded ? "VP8" : "DXGI"} frame ${index} at ${x},${y} expected ${expected}, got ${actual}`);
      maxError = Math.max(maxError, error);
    }
  }
  return maxError;
}

const flags = frame => Number(frame.format === "NV12") | (Number(frame.bt709) << 1) | (Number(frame.fullRange) << 2) | (Number(frame.format === "BGRX") << 3);

async function presentBatch(probe, canvas, decoded, frames, fallback) {
  const first = decoded[0];
  const { width, height } = first;
  canvas.width = width;
  canvas.height = height;
  const context = canvas.getContext("webgpu");
  const configure = context.configure;
  let format;
  context.configure = function (options) {
    const selected = { ...options };
    if (fallback) delete selected.toneMapping;
    format = selected.format;
    return configure.call(this, selected);
  };
  const data = new Uint8Array(first.data.length * decoded.length);
  const timeline = [];
  const submit = GPUQueue.prototype.submit;
  const getTexture = context.getCurrentTexture;
  let current = false, pending;
  // Snapshot the canvas in the turn that submits the image. After the next
  // display refresh WebKit may have already discarded its drawing buffer.
  context.getCurrentTexture = function () {
    current = true;
    return getTexture.call(this);
  };
  GPUQueue.prototype.submit = function (commands) {
    const result = submit.call(this, commands);
    if (current) {
      current = false;
      if (pending || !decoded[timeline.length]) throw Error("Multiple canvas writes per video frame");
      pending = new VideoFrame(canvas, { timestamp: decoded[timeline.length].timestamp, duration: 33333 });
    }
    return result;
  };
  try {
    for (const [i, frame] of decoded.entries()) {
      if (flags(frame) !== flags(first) || frame.data.length !== first.data.length ||
          frame.width !== width || frame.height !== height || frame.layout[0].stride !== first.layout[0].stride)
        throw Error("Unexpected layout change in a single video batch");
      data.set(frame.data, i * first.data.length);
    }
    await probe.verify_webcodecs_batch(canvas, data, first.layout[0].stride, flags(first),
      Uint32Array.from(decoded, frame => frame.timestamp), (timestamp, extended, fence, slot) => {
        const i = timeline.length;
        if (decoded[i]?.timestamp !== timestamp || fence !== 2 * (i + 1) || slot !== i % 2 ||
            !format || extended !== (format === "rgba16float") || (fallback && extended))
          throw Error("DXGI video fence, slot, canvas range or timestamp mismatch");
        if (!pending || pending.timestamp !== timestamp) throw Error("Missing submitted video frame");
        frames.push(pending);
        pending = undefined;
        timeline.push({ timestamp, extended, format, fence, slot });
      });
    if (timeline.length !== decoded.length) throw Error("Missing DXGI video frame");
    return timeline;
  } finally {
    pending?.close();
    delete context.getCurrentTexture;
    GPUQueue.prototype.submit = submit;
    delete context.configure;
  }
}

// Fixed VP8 units encoded from 32x32 neutral I420 levels 32, 128 and 224.
// The first delta refreshes LAST only. Seek by repeating the key frame
// inside the batch, independently of the current host encoder's decisions.
async function verifyReferences(host, config) {
  const key = [80,2,0,157,1,42,32,0,32,0,0,7,8,133,133,136,153,132,136,1,36,16,0,60,135,158,78,0,254,255,128,200,0];
  const delta = [209,1,0,0,16,9,32,0,192,0,195,127,160,96,0,42,128,0];
  const next = [209,1,0,0,16,9,32,0,192,0,242,191,160,96,0,124,192,254,255,128,84,0];
  // This delta starts with a zero segmentation flag, so each subsequent
  // equiprobable literal consumes one raw bit. Set copy_gf=2, copy_arf=1
  // in bits 34..37 of partition zero. ALTREF is copied before GOLDEN.
  const copy = next.slice();
  copy[7] = 0x24;
  const units = [key, delta, copy, delta, key, delta].map((data, i) => ({
    data: Uint8Array.from(data), timestamp: 20 * i, type: data === key ? "key" : "delta",
  }));
  const decoded = await host.decode(config, units);
  const slots = [[], [0, 0, 0], [20, 0, 0], [40, 20, 20], [], [80, 80, 80]];
  const levels = [32, 128, 224, 128, 32, 128];
  for (const [i, frame] of decoded.entries()) {
    if (frame.references.join() !== slots[i].join() || Math.abs(gray(frame) - (levels[i] - 16) * 255 / 219) > 6)
      throw Error("VP8 last, golden or alternate reference changed at " + i);
  }
  await rejected(host.decode(config, units.slice(1)), "DataError");
  const truncated = Uint8Array.from(delta);
  truncated[0] = (2 << 5) | 17;
  truncated[1] = 0;
  await rejected(host.decode(config, [units[0], { ...units[1], data: truncated }]), "DataError");
  return decoded.map(frame => frame.references);
}

async function verifyEpoch(host, config, packet) {
  const entered = Promise.withResolvers();
  const release = Promise.withResolvers();
  const stale = source(config, 32, packet.timestamp);
  try {
    const session = host.transcode(config, [packet], config, async (_, signal) => {
      entered.resolve(signal);
      await release.promise;
      return [stale];
    });
    const signal = await Promise.race([entered.promise, session]);
    host.reset();
    await rejected(session, "AbortError");
    if (!signal.aborted) throw Error("Reset left video processor live");
    const fresh = host.decode(config, [packet]);
    release.resolve();
    const [frame] = await fresh;
    if (stale.format !== null || frame.timestamp !== packet.timestamp || frame.references.length)
      throw Error("Late video output survived reset");
  } finally {
    release.resolve();
    stale.close();
  }
}

async function verifyUnsupported(host, config, packet) {
  const rejectedControls = [];
  for (const field of ["protected", "references", "dpb", "slices", "motion", "headers", "metadata", "reorder", "bitDepth"]) {
    if (await host.probe({ ...config, [field]: true })) throw Error("Unsupported codec control admitted: " + field);
    await rejected(host.decode(config, [{ ...packet, [field]: true }]), "NotSupportedError");
    rejectedControls.push(field);
  }
  // Reject destination controls before attempting to consume any input.
  await rejected(host.transcode(config, [], { ...config, protected: true }, null), "NotSupportedError");
  const corrupt = mutator => {
    const data = packet.data.slice();
    mutator(data);
    return rejected(host.decode(config, [{ ...packet, data }]), "DataError");
  };
  await corrupt(data => data[3] ^= 1); // key-frame sync
  await corrupt(data => data[0] &= ~16); // hidden frame
  await corrupt(data => data[2] = 255); // truncated first partition
  await rejected(host.decode(config, [{ ...packet, type: "delta" }]), "DataError");
  await rejected(host.decode(config, [packet, packet]), "DataError");
  await rejected(host.decode(config, [packet, { ...packet, timestamp: 0 }]), "DataError");
  await rejected(host.encode(config, [source({ ...config, width: 48 }, 128, 0)]), "DataError");
  await rejected(host.transcode(config, [packet], config, () => [source(config, 32, 0)]), "DataError");
  return rejectedControls;
}

// Exercise the guest D3D11On12 VideoProcessorBlt and waitable DXGI Present.
// Capture during the submit, but do not encode before the wait completes.
async function verifyGuest(host, config, probe) {
  const output = { ...config, width: 4, height: 2 };
  const timestamp = 2 ** 34 + 200;
  const packets = await host.encode(config, [source(config, 128, timestamp)]);
  let expected, waitableRanges, frame;
  try {
    const encoded = await host.transcode(config, packets, output, async ([sample]) => {
      expected = gray(sample) / 2;
      waitableRanges = await verifyCanvasRange(probe, {
        data: sample.data, pitch: sample.layout[0].stride, flags: flags(sample), expected,
        capture(canvas) { frame = new VideoFrame(canvas, { timestamp: sample.timestamp }); },
      });
      return [frame];
    });
    const [decoded] = await host.decode(output, encoded);
    if (decoded.timestamp !== timestamp || Math.abs(gray(decoded) - expected) > 6)
      throw Error("Guest video output or timestamp changed");
    return { waitableRanges, guest: {
      timestamp, bytes: encoded[0].data.length, width: decoded.width, height: decoded.height,
      error: Math.abs(gray(decoded) - expected),
    } };
  } finally {
    frame?.close();
  }
}

export async function verifyWebCodecs(probe) {
  const loss = new AbortController();
  const host = new CodecBridge(loss.signal);
  const config = { codec: "vp8", width: 32, height: 32, framerate: 30, bitrate: 250000, bitrateMode: "variable" };
  const start = performance.now();
  const frames = [];
  let maps = 0;
  const originalMap = GPUBuffer.prototype.mapAsync;
  try {
    if (!await host.probe(config)) return { codec: "vp8", status: "unavailable" };
    const timestamps = [1000, 34333, 67666];
    const codes = [32, 128, 224];
    const packets = await host.encode(config, codes.map((v, i) => source(config, v, timestamps[i])));
    if (packets.length !== 3 || packets[0].type !== "key") throw Error("No VP8 key frame");
    const canvas = document.createElement("canvas");
    const trackMaps = function (...a) { maps++; return originalMap.apply(this, a); };
    const second = { ...config, bitrate: 500000, bitrateMode: "constant" };
    if (!await host.probe(second)) second.bitrateMode = "variable";
    let decoded, decodedMs, timeline, outputError, processMs;
    const encoded = await host.transcode(config, packets, second, async batch => {
      decoded = batch;
      decodedMs = performance.now() - start;
      for (const [i, frame] of decoded.entries()) {
        if (frame.timestamp !== timestamps[i] || Math.abs(gray(frame) - (codes[i] - 16) * 255 / 219) > 6)
          throw Error("Unexpected decoded VP8 luma or order at " + i);
        const refs = frame.references;
        if (refs.length !== (packets[i].type === "key" ? 0 : 3) ||
            refs.some(time => !timestamps.slice(0, i).includes(time)))
          throw Error("Unexpected VP8 reference at " + i);
      }
      GPUBuffer.prototype.mapAsync = trackMaps;
      timeline = await presentBatch(probe, canvas, decoded, frames, false);
      GPUBuffer.prototype.mapAsync = originalMap;
      if (maps || frames.length !== 3) throw Error("Unexpected frame import or hidden staging map");
      outputError = frames.map((frame, i) => checkPixels(frame, decoded, i, false));
      processMs = performance.now() - start - decodedMs;
      return frames;
    });
    const roundtrip = await host.decode(second, encoded);
    const encodeMs = performance.now() - start - processMs - decodedMs;
    const encodedError = roundtrip.map((frame, i) => {
      if (frame.timestamp !== timestamps[i]) throw Error("VP8 timestamp changed at " + i);
      return checkPixels(frame, decoded, i, true);
    });
    const { waitableRanges, guest } = await verifyGuest(host, config, probe);
    // Retire a queued session before it can deliver, then seek from the
    // original key unit. Invalid new-generation input invalidates its batch.
    const stale = host.decode(config, packets);
    host.reset();
    await rejected(stale, "AbortError");
    const referenceSlots = await verifyReferences(host, config);
    await verifyEpoch(host, config, packets[0]);
    const rejectedControls = await verifyUnsupported(host, config, packets[0]);
    const seek = await host.decode(config, [packets[0]]);
    if (seek.length !== 1 || seek[0].timestamp !== timestamps[0]) throw Error("Lost key frame after reset");
    const resized = { ...config, width: 48 };
    const newPackets = await host.encode(resized, [source(resized, 128, 0)]);
    const [changed] = await host.decode(resized, newPackets);
    if (changed.width !== resized.width || Math.abs(gray(changed) - 130) > 6) throw Error("Stale decoder format");
    GPUBuffer.prototype.mapAsync = trackMaps;
    const reset = await presentBatch(probe, canvas, [changed], frames, true);
    GPUBuffer.prototype.mapAsync = originalMap;
    if (maps) throw Error("Resized DXGI video used hidden readback");
    const resetError = checkPixels(frames.at(-1), [changed], 0, false);
    const pending = host.decode(resized, newPackets);
    loss.abort(new DOMException("GPU device lost", "AbortError"));
    await rejected(pending, "AbortError");
    await rejected(host.probe(config), "AbortError");
    return {
      status: "passed", codec: config.codec, width: config.width, height: config.height,
      timestamps, format: decoded[0].format, pitch: decoded[0].layout[0].stride,
      referenceSlots, references: decoded.map(frame => frame.references),
      payloadBytes: packets.map(p => p.data.byteLength), outputBytes: encoded.map(p => p.data.byteLength),
      bitrate: [config.bitrate, second.bitrate], bitrateMode: [config.bitrateMode, second.bitrateMode],
      timeline, waitableRanges, guest, rejectedControls, reset, outputError, encodedError, resetError, decodedMs, processMs, encodeMs, maps,
    };
  } finally {
    GPUBuffer.prototype.mapAsync = originalMap;
    for (const frame of frames) frame.close();
    host.reset();
  }
}
