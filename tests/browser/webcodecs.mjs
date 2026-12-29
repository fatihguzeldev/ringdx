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

function gray({ data, layout, width, height, fullRange }) {
  let sum = 0;
  for (let y = 0; y < height; y++) {
    const start = layout[0].offset + y * layout[0].stride;
    for (let x = 0; x < width; x++) sum += data[start + x];
  }
  const code = sum / (width * height);
  return fullRange ? code : (code - 16) * 255 / 219;
}

async function rejected(operation, name) {
  const error = await operation.then(() => undefined, e => e);
  if (error?.name !== name) throw Error(`Expected codec ${name}, got ${error}`);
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
    for (const field of ["protected", "references", "slices", "motion", "headers", "reorder"]) {
      if (await host.probe({ ...config, [field]: true })) throw Error("Unsupported codec control admitted: " + field);
    }
    const timestamps = [1000, 34333, 67666];
    const codes = [32, 128, 224];
    const packets = await host.encode(config, codes.map((v, i) => source(config, v, timestamps[i])));
    if (packets.length !== 3 || packets[0].type !== "key") throw Error("No VP8 key frame");
    const decoded = await host.decode(config, packets);
    const decodedMs = performance.now() - start;
    const canvas = document.createElement("canvas");
    canvas.width = config.width;
    canvas.height = config.height;
    GPUBuffer.prototype.mapAsync = function (...a) { maps++; return originalMap.apply(this, a); };
    for (const [i, frame] of decoded.entries()) {
      if (frame.timestamp !== timestamps[i] || Math.abs(gray(frame) - (codes[i] - 16) * 255 / 219) > 6)
        throw Error("Unexpected decoded VP8 luma or order at " + i);
      const flags = Number(frame.format === "NV12") | (Number(frame.bt709) << 1) | (Number(frame.fullRange) << 2);
      await probe.verify_webcodecs_frame(canvas, frame.data, frame.layout[0].stride, flags, frame.timestamp,
        timestamp => frames.push(new VideoFrame(canvas, { timestamp, duration: 33333 })));
    }
    GPUBuffer.prototype.mapAsync = originalMap;
    if (maps || frames.length !== 3) throw Error("Unexpected frame import or hidden staging map");
    const processMs = performance.now() - start - decodedMs;
    const second = { ...config, bitrate: 500000, bitrateMode: "constant" };
    if (!await host.probe(second)) second.bitrateMode = "variable";
    const encoded = await host.encode(second, frames);
    const roundtrip = await host.decode(second, encoded);
    const encodeMs = performance.now() - start - processMs - decodedMs;
    for (const [i, frame] of roundtrip.entries()) {
      const expected = gray(decoded[i]) / 2;
      if (frame.timestamp !== timestamps[i] || Math.abs(gray(frame) - expected) > 8)
        throw Error(`VP8 processed frame ${i} expected ${expected}, got ${gray(frame)}`);
    }
    // Retire a queued session before it can deliver, then seek from the
    // original key unit. Invalid new-generation input invalidates its batch.
    const stale = host.decode(config, packets);
    host.reset();
    await rejected(stale, "AbortError");
    await rejected(host.decode(config, [{ ...packets[0], type: "delta" }]), "DataError");
    const damaged = packets[0].data.slice();
    damaged[3] ^= 1;
    await rejected(host.decode(config, [{ ...packets[0], data: damaged }]), "DataError");
    const seek = await host.decode(config, [packets[0]]);
    if (seek.length !== 1 || seek[0].timestamp !== timestamps[0]) throw Error("Lost key frame after reset");
    const resized = { ...config, width: 48 };
    const newPackets = await host.encode(resized, [source(resized, 128, 0)]);
    const [changed] = await host.decode(resized, newPackets);
    if (changed.width !== resized.width || Math.abs(gray(changed) - 130) > 6) throw Error("Stale decoder format");
    const pending = host.decode(resized, newPackets);
    loss.abort(new DOMException("GPU device lost", "AbortError"));
    await rejected(pending, "AbortError");
    await rejected(host.probe(config), "AbortError");
    return {
      status: "passed", codec: config.codec, width: config.width, height: config.height,
      timestamps, format: decoded[0].format, pitch: decoded[0].layout[0].stride,
      payloadBytes: packets.map(p => p.data.byteLength), outputBytes: encoded.map(p => p.data.byteLength),
      bitrate: [config.bitrate, second.bitrate], bitrateMode: [config.bitrateMode, second.bitrateMode],
      decodedMs, processMs, encodeMs, maps,
    };
  } finally {
    GPUBuffer.prototype.mapAsync = originalMap;
    for (const frame of frames) frame.close();
    host.reset();
  }
}
