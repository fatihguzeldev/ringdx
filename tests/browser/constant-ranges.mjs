import init, { setup } from "./generated/browser_fixture.js";

async function run() {
  await init();
  const requestDevice = GPUAdapter.prototype.requestDevice;
  const adapter = await navigator.gpu.requestAdapter();
  if (!adapter) throw Error("WebGPU adapter unavailable");
  let alignment;
  const errors = [];
  GPUAdapter.prototype.requestDevice = async function (descriptor) {
    const device = await requestDevice.call(this, descriptor);
    alignment = Math.max(
      device.limits.minUniformBufferOffsetAlignment,
      device.limits.minStorageBufferOffsetAlignment,
      256,
    );
    device.addEventListener("uncapturederror", ({ error }) => errors.push(error.message));
    return device;
  };
  let probe;
  try {
    probe = await setup(document.querySelector("#ring"));
  } finally {
    GPUAdapter.prototype.requestDevice = requestDevice;
  }

  const operations = [
    [GPUDevice.prototype, "createBuffer", "bufferAllocations"],
    [GPUDevice.prototype, "createRenderPipeline", "pipelineVariants"],
    [GPUDevice.prototype, "createBindGroup", "constantBindGroups", ({ label }) =>
      label === "Direct3D constant buffer bindings"],
    [GPURenderPassEncoder.prototype, "setBindGroup", "constantGroupBinds", (_, group) =>
      group?.label === "Direct3D constant buffer bindings"],
    [GPUQueue.prototype, "writeBuffer", "bufferWrites"],
    [GPUQueue.prototype, "writeTexture", "textureWrites"],
    [GPUCommandEncoder.prototype, "copyBufferToBuffer", "bufferCopies"],
    [GPUCommandEncoder.prototype, "beginRenderPass", "renderPasses"],
    [GPUCommandEncoder.prototype, "beginComputePass", "computePasses"],
    [GPUBuffer.prototype, "mapAsync", "mapRequests"],
  ];
  const counters = Array.from({ length: 2 }, () => ({
    ...Object.fromEntries(operations.map(([, , key]) => [key, 0])),
    bufferBytesCopied: 0,
  }));
  let phase = -1;
  const restore = operations.map(([owner, method, key, matches]) => {
    const original = owner[method];
    owner[method] = function (...args) {
      if (phase >= 0 && (!matches || matches(...args))) {
        counters[phase][key]++;
        if (key === "bufferCopies") counters[phase].bufferBytesCopied += args[4];
      }
      return original.apply(this, args);
    };
    return () => { owner[method] = original; };
  });
  let timings;
  try {
    timings = await probe.measure_d3d11_constant_ranges(
      alignment, () => performance.now(), mode => { phase = mode; },
    );
  } finally {
    for (const undo of restore) undo();
    probe.free();
  }
  if (errors.length) throw Error(errors.join("\n"));
  const draws = 10_000;
  const scenarios = ["fixed", "rotating-16-ranges"].map((name, mode) => {
    const counts = counters[mode];
    for (const key of [
      "bufferAllocations", "pipelineVariants", "bufferWrites", "textureWrites",
      "bufferCopies", "bufferBytesCopied", "computePasses", "mapRequests",
    ]) {
      if (counts[key] !== 0) throw Error(`${name}: unexpected ${key} = ${counts[key]}`);
    }
    if (!counts.renderPasses || !counts.constantGroupBinds ||
        (!mode && counts.constantBindGroups)) {
      throw Error(`${name}: unexpected pass/binding counts: ${JSON.stringify(counts)}`);
    }
    const ringdx = Array.from({ length: draws }, (_, draw) => {
      const i = (mode * draws + draw) * 2;
      return [timings[i], timings[i + 1]];
    });
    return {
      name, ringdx,
      stats: {
        draws, ringRanges: 16, offsetAlignmentBytes: alignment, uploadBytes: 0,
        ...counts, drawsReusingConstantGroup: draws - counts.constantBindGroups,
      },
    };
  });
  return {
    browser: navigator.userAgent,
    adapter: { vendor: adapter.info.vendor, architecture: adapter.info.architecture },
    features: [...adapter.features],
    limits: { constantOffsetAlignment: alignment },
    timingFields: ["setConstantRangeUs", "setRangeAndEncodeDrawUs"],
    scenarios,
  };
}

try {
  await fetch("/result", { method: "POST", body: JSON.stringify({ data: await run() }) });
} catch (error) {
  await fetch("/result", { method: "POST", body: JSON.stringify({ error: String(error) }) });
}
