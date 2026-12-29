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
  if (!encoder.supported || !decoder.supported || encoder.config.bitrateMode !== bitrateMode ||
      encoder.config.bitrate !== bitrate || encoder.config.latencyMode !== "realtime") return null;
  return { encoder: encoder.config, decoder: decoder.config };
}

function invalid(message) { throw new DOMException(message, "DataError"); }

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

async function run({ method, config, input }) {
  const encoding = method === "encode";
  const outputs = [];
  let codec, failure;
  try {
    const support = await negotiate(config);
    if (method === "probe") return !!support;
    if (!support) throw new DOMException("Unsupported video configuration", "NotSupportedError");
    if (!input.length || input.some((v, i) => !Number.isSafeInteger(v.timestamp) ||
        (i && v.timestamp <= input[i - 1].timestamp))) invalid("Expected ordered unique timestamps");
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
      if (input[0].type !== "key") invalid("Seek requires a key frame");
      codec = new VideoDecoder(callbacks);
      codec.configure(support.decoder);
      for (const unit of input) {
        const data = unit.data;
        if (!(data instanceof Uint8Array) || data.length < 3 ||
            (unit.type === "key") !== ((data[0] & 1) === 0)) invalid("Invalid VP8 frame tag");
        if (unit.type === "key" && (data.length < 10 || data[3] !== 0x9d || data[4] !== 1 ||
            data[5] !== 0x2a || (data[6] | data[7] << 8) !== config.width ||
            (data[8] | data[9] << 8) !== config.height)) invalid("Invalid VP8 key frame");
        codec.decode(new EncodedVideoChunk(unit));
      }
    }
    await codec.flush();
    if (failure) throw failure;
    if (outputs.length !== input.length || outputs.some((v, i) => v.timestamp !== input[i].timestamp))
      invalid("Video output count or timestamp mismatch");
    if (encoding) return outputs.map(packet);
    const frames = [];
    for (const frame of outputs) frames.push(await planes(frame, config));
    return frames;
  } finally {
    if (codec && codec.state !== "closed") codec.close();
    for (const frame of encoding ? input : outputs) frame.close();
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
