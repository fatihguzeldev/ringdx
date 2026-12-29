// One batch starts at a key frame. References are managed by the codec.
// This profile does not accept explicit DPB, slice, motion or header control.
const keys = new Set(["codec", "width", "height", "framerate", "bitrate", "bitrateMode"]);
let staging = new Uint8Array(0);

async function negotiate(config) {
  if (!globalThis.VideoEncoder || !globalThis.VideoDecoder || !globalThis.VideoFrame ||
      !config || Object.keys(config).some(key => !keys.has(key))) return null;
  const { codec, width, height, framerate, bitrate, bitrateMode } = config;
  if (codec !== "vp8" || ![width, height, bitrate, framerate].every(n => Number.isSafeInteger(n) && n > 0) ||
      width % 2 || height % 2 || width > 16383 || height > 16383 ||
      !["constant", "variable"].includes(bitrateMode)) return null;
  const [encoder, decoder] = await Promise.all([
    VideoEncoder.isConfigSupported({ ...config, latencyMode: "realtime" }),
    VideoDecoder.isConfigSupported({ codec, codedWidth: width, codedHeight: height }),
  ]);
  if (!encoder.supported || !decoder.supported || encoder.config.latencyMode !== "realtime" ||
      Object.keys(config).some(k => encoder.config[k] !== config[k]) ||
      decoder.config.codec !== codec || decoder.config.codedWidth !== width || decoder.config.codedHeight !== height)
    return null;
  return { encoder: encoder.config, decoder: decoder.config };
}

function invalid(message) { throw new DOMException(message, "DataError"); }

// VP8's first partition uses the boolean range decoder even for the
// equiprobable literals preceding the coefficient probability tables.
// Read only the reference updates (RFC 6386 sections 7 and 9). The
// decoder owns the actual reference pictures throughout this batch.
function referenceFrames(units, { width, height }) {
  let pool;
  return units.map(unit => {
    if (Object.keys(unit).some(k => !["type", "timestamp", "duration", "data"].includes(k)))
      throw new DOMException("Explicit picture controls unavailable", "NotSupportedError");
    if (unit.duration !== undefined && (!Number.isSafeInteger(unit.duration) || unit.duration < 0))
      invalid("Invalid video duration");
    const { data, type, timestamp } = unit;
    if (!(data instanceof Uint8Array) || data.length < 3) invalid("Missing VP8 frame tag");
    const tag = data[0] | data[1] << 8 | data[2] << 16;
    const key = !(tag & 1);
    if (type !== (key ? "key" : "delta") || (tag & 8) || !(tag & 16))
      invalid("Expected a supported, visible VP8 frame");
    const index = key ? 10 : 3;
    const length = tag >>> 5;
    const end = index + length;
    if (length < 2 || end > data.length) invalid("Truncated VP8 first partition");
    if (key) {
      if (data[3] !== 0x9d || data[4] !== 1 || data[5] !== 0x2a ||
          (data[6] | data[7] << 8) !== width || (data[8] | data[9] << 8) !== height)
        invalid("Invalid VP8 key frame");
      pool = [timestamp, timestamp, timestamp];
      return [];
    }
    if (!pool) invalid("Seek requires a key frame");
    const before = pool;
    pool = updateReferences(data, index, end, pool, timestamp);
    return before;
  });
}

function updateReferences(data, index, end, pool, timestamp) {
  let range = 255, value = data[index++] << 8 | data[index++], bits = 0;
  function read(n) {
    let result = 0;
    for (let i = 0; i < n; i++) {
      const split = (range + 1) >> 1;
      const bit = value >= (split << 8);
      if (bit) {
        value -= split << 8;
        range -= split;
      } else {
        range = split;
      }
      result = result * 2 + Number(bit);
      while (range < 128) {
        range *= 2;
        value *= 2;
        if (++bits === 8) {
          if (index === end) invalid("Truncated VP8 reference update");
          value += data[index++];
          bits = 0;
        }
      }
    }
    return result;
  }
  const updates = (count, width) => {
    for (let i = 0; i < count; i++) if (read(1)) read(width);
  };
  if (read(1)) { // segmentation
    const map = read(1);
    if (read(1)) {
      read(1);
      updates(4, 8);
      updates(4, 7);
    }
    if (map) updates(3, 8);
  }
  read(10); // filter type, level, sharpness
  if (read(1) && read(1)) updates(8, 7);
  read(9); // partition count and base quantizer
  updates(5, 5);
  const golden = read(1), alternate = read(1);
  const toGolden = golden ? 0 : read(2);
  const toAlternate = alternate ? 0 : read(2);
  if (toGolden === 3 || toAlternate === 3) invalid("Reserved VP8 reference selector");
  read(3); // sign bias and entropy refresh
  // Copy ALTREF first, then GOLDEN from the updated pool. Both
  // copies precede refreshes with the current picture (RFC 6386, section 20.4).
  const [last, gold, alt] = pool;
  const copied = [alt, last, gold][toAlternate];
  return [
    read(1) ? timestamp : last,
    golden ? timestamp : [gold, last, copied][toGolden],
    alternate ? timestamp : copied,
  ];
}

function packet(chunk) {
  const data = new Uint8Array(chunk.byteLength);
  chunk.copyTo(data);
  return { data, type: chunk.type, timestamp: chunk.timestamp, duration: chunk.duration ?? undefined };
}

async function planes(frame, { width, height }) {
  const { format, timestamp, visibleRect: rect, colorSpace } = frame;
  // Firefox can expose the decoded surface as opaque BGRX. Keep those
  // native RGB bytes and their pitch, without synthesizing a YUV image.
  const packed = format === "BGRX";
  if (rect.width !== width || rect.height !== height ||
      (!packed && ((format !== "I420" && format !== "NV12") ||
       ![null, "bt709", "bt470bg", "smpte170m"].includes(colorSpace.matrix)))) {
    throw new DOMException(`No exact plane import (${format}, ${rect.width}x${rect.height}, ${colorSpace.matrix})`, "NotSupportedError");
  }
  const pitch = Math.ceil(width * (packed ? 4 : 1) / 64) * 64;
  const yBytes = pitch * height;
  const layout = [{ offset: 0, stride: pitch }];
  if (format === "NV12") layout.push({ offset: yBytes, stride: pitch });
  if (format === "I420") layout.push({ offset: yBytes, stride: pitch / 2 },
                                      { offset: yBytes + yBytes / 4, stride: pitch / 2 });
  const size = packed ? yBytes : yBytes + yBytes / 2;
  if (staging.length < size) staging = new Uint8Array(size);
  // Padding must not contain bytes belonging to a previous frame.
  staging.fill(0, 0, size);
  const copied = await frame.copyTo(staging, { layout, rect });
  if (copied.length !== layout.length ||
      copied.some(({ offset, stride }, i) => offset !== layout[i].offset || stride !== layout[i].stride))
    invalid("The decoder changed the requested plane layout");
  if (packed) {
    for (let y = 0; y < height; y++) {
      const row = y * pitch;
      for (let x = 3; x < width * 4; x += 4) staging[row + x] = 255;
    }
  }
  return {
    format, width, height, timestamp, layout, data: staging.slice(0, size),
    bt709: !packed && colorSpace.matrix === "bt709", fullRange: packed || colorSpace.fullRange === true,
  };
}

async function run({ method, config, input, destination }) {
  const encoding = method === "encode";
  const outputs = [];
  let codec, failure;
  try {
    const support = await negotiate(config);
    if (method === "probe") return !!support;
    if (!support || (destination !== undefined && !await negotiate(destination)))
      throw new DOMException("Unsupported video configuration", "NotSupportedError");
    if (!Array.isArray(input) || !input.length) invalid("Empty video batch");
    for (const [i, frame] of input.entries()) {
      if (!Number.isSafeInteger(frame?.timestamp) || (i && frame.timestamp <= input[i - 1].timestamp))
        invalid("Expected ordered unique timestamps");
    }
    const references = encoding ? null : referenceFrames(input, config);
    const callbacks = {
      output: value => outputs.push(value),
      error: error => { failure ??= error; },
    };
    if (encoding) {
      codec = new VideoEncoder(callbacks);
      codec.configure(support.encoder);
      for (const [i, frame] of input.entries()) {
        if (frame.displayWidth !== config.width || frame.displayHeight !== config.height)
          invalid("Encoder input dimensions changed");
        codec.encode(frame, { keyFrame: i === 0 });
      }
    } else {
      codec = new VideoDecoder(callbacks);
      codec.configure(support.decoder);
      for (const unit of input) codec.decode(new EncodedVideoChunk(unit));
    }
    await codec.flush();
    if (failure) throw failure;
    if (outputs.length !== input.length || outputs.some((v, i) => v.timestamp !== input[i].timestamp))
      invalid("Video output count or timestamp mismatch");
    if (encoding) {
      const encoded = outputs.map(packet);
      referenceFrames(encoded, config);
      return encoded;
    }
    const frames = [];
    for (const [i, frame] of outputs.entries())
      frames.push({ ...await planes(frame, config), references: references[i] });
    return frames;
  } finally {
    if (codec && codec.state !== "closed") codec.close();
    for (const frame of encoding && Array.isArray(input) ? input : outputs) frame?.close?.();
  }
}

// Serialize batches so a frame copy never races reuse of the staging area.
let ready = Promise.resolve();
self.onmessage = ({ data }) => {
  ready = ready.then(async () => {
    const { generation, id } = data;
    try {
      const output = await run(data);
      const transfers = Array.isArray(output) ? output.map(item => item.data.buffer) : [];
      self.postMessage({ generation, id, output }, transfers);
    } catch ({ name, message }) {
      self.postMessage({ generation, id, failure: { name, message } });
    }
  });
};
