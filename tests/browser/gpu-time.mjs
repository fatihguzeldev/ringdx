// Instrument a second run of the same frame at WebGPU's render-pass boundary,
// including passes issued by the Rust bindings. Ordinary CPU timings use the
// original prototype methods. Optional compute durations are reported separately.
// Queue writes, buffer copies and inter-pass gaps are excluded.
export function gpuTimers(maxPasses = 4) {
  const queriesPerSet = 4096;
  const maxQueries = maxPasses * 2;
  const devices = new WeakMap();
  const encoders = new WeakMap();
  const requestDevice = GPUAdapter.prototype.requestDevice;
  GPUAdapter.prototype.requestDevice = async function (options = {}) {
    if (!this.features.has("timestamp-query"))
      return requestDevice.call(this, options);
    const requiredFeatures = [
      ...new Set([...(options.requiredFeatures || []), "timestamp-query"]),
    ];
    const device = await requestDevice.call(this, {
      ...options,
      requiredFeatures,
    });
    devices.set(device, {
      queries: Array.from({ length: Math.ceil(maxQueries / queriesPerSet) }, (_, index) =>
        device.createQuerySet({
          type: "timestamp",
          count: Math.min(queriesPerSet, maxQueries - index * queriesPerSet),
        }),
      ),
      resolve: device.createBuffer({
        size: maxPasses * 16,
        usage: GPUBufferUsage.QUERY_RESOLVE | GPUBufferUsage.COPY_SRC,
      }),
      read: device.createBuffer({
        size: maxPasses * 16,
        usage: GPUBufferUsage.COPY_DST | GPUBufferUsage.MAP_READ,
      }),
    });
    return device;
  };
  const create = GPUDevice.prototype.createCommandEncoder;
  const pass = GPUCommandEncoder.prototype.beginRenderPass;
  const compute = GPUCommandEncoder.prototype.beginComputePass;
  return async function timed(render, passLabel, extra) {
    const passes = [];
    let device,
      count = 0;
    GPUDevice.prototype.createCommandEncoder = function (...args) {
      const encoder = create.apply(this, args);
      encoders.set(encoder, this);
      return encoder;
    };
    function timedPass(method, kind, descriptor) {
      const owner = encoders.get(this),
        pool = devices.get(owner);
      if (!pool || (passLabel && descriptor.label !== passLabel))
        return method.call(this, descriptor);
      const frame = extra?.traceFrame?.();
      if (extra?.traceFrame && frame == null)
        return method.call(this, descriptor);
      if ((device && owner !== device) || count + 2 > maxQueries)
        throw Error("unexpected timed pass");
      device = owner;
      const index = count % queriesPerSet;
      const timestampWrites = {
        querySet: pool.queries[Math.floor(count / queriesPerSet)],
        beginningOfPassWriteIndex: index,
        endOfPassWriteIndex: index + 1,
      };
      count += 2;
      passes.push({ kind, frame, label: descriptor.label });
      return method.call(this, { ...descriptor, timestampWrites });
    }
    GPUCommandEncoder.prototype.beginRenderPass = function (descriptor) {
      return timedPass.call(this, pass, "render", descriptor);
    };
    if (extra) {
      GPUCommandEncoder.prototype.beginComputePass = function (descriptor = {}) {
        return timedPass.call(this, compute, "compute", descriptor);
      };
    }
    try {
      await render();
    } finally {
      GPUDevice.prototype.createCommandEncoder = create;
      GPUCommandEncoder.prototype.beginRenderPass = pass;
      if (extra) GPUCommandEncoder.prototype.beginComputePass = compute;
    }
    if (!count) return null;
    const pool = devices.get(device),
      encoder = device.createCommandEncoder();
    // Each complete block starts at a 256-byte-aligned destination offset.
    for (let start = 0; start < count; start += queriesPerSet) {
      encoder.resolveQuerySet(
        pool.queries[start / queriesPerSet], 0,
        Math.min(queriesPerSet, count - start), pool.resolve, start * 8,
      );
    }
    encoder.copyBufferToBuffer(pool.resolve, 0, pool.read, 0, count * 8);
    device.queue.submit([encoder.finish()]);
    await pool.read.mapAsync(GPUMapMode.READ);
    const stamps = new BigUint64Array(pool.read.getMappedRange(0, count * 8));
    let ns = 0n, computeNs = 0n;
    for (let i = 0; i < count; i += 2) {
      const elapsed = stamps[i + 1] - stamps[i];
      if (passes[i / 2].kind === "compute") computeNs += elapsed;
      else ns += elapsed;
    }
    if (extra) extra.computeMs = Number(computeNs) / 1e6;
    if (extra?.traceFrame) {
      extra.passes = passes.map((pass, i) => ({
        ...pass,
        start: Number(stamps[2 * i] - stamps[0]) / 1e6,
        end: Number(stamps[2 * i + 1] - stamps[0]) / 1e6,
      }));
    }
    pool.read.unmap();
    return Number(ns) / 1e6;
  };
}
