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
    [GPUCommandEncoder.prototype, "copyTextureToTexture", "textureCopies"],
    [GPUCommandEncoder.prototype, "beginRenderPass", "renderPasses"],
    [GPUCommandEncoder.prototype, "beginComputePass", "computePasses"],
    [GPUBuffer.prototype, "mapAsync", "mapRequests"],
  ];
  const counters = Array.from({ length: 6 }, () => ({
    ...Object.fromEntries(operations.map(([, , key]) => [key, 0])),
    bufferBytesCopied: 0,
    textureBytesCopied: 0,
    uploadBytes: 0,
  }));
  let phase = -1;
  const restore = operations.map(([owner, method, key, matches]) => {
    const original = owner[method];
    owner[method] = function (...args) {
      if (phase >= 0 && (!matches || matches(...args))) {
        counters[phase][key]++;
        if (key === "bufferCopies") counters[phase].bufferBytesCopied += args[4];
        if (key === "bufferAllocations" && args[0].mappedAtCreation) {
          counters[phase].uploadBytes += args[0].size;
        }
        if (key === "bufferWrites") {
          const data = args[2];
          const stride = data.BYTES_PER_ELEMENT ?? 1;
          counters[phase].uploadBytes += args[4] === undefined
            ? data.byteLength - (args[3] ?? 0) * stride
            : args[4] * stride;
        }
        if (key === "textureWrites") counters[phase].uploadBytes += args[1].byteLength;
        if (key === "textureCopies") {
          const extent = args[2];
          counters[phase].textureBytesCopied +=
            extent.width * (extent.height ?? 1) * (extent.depthOrArrayLayers ?? 1) * 4;
        }
      }
      return original.apply(this, args);
    };
    return () => { owner[method] = original; };
  });
  const canvas = document.createElement("canvas");
  canvas.width = canvas.height = 64;
  const pixels = new OffscreenCanvas(canvas.width, canvas.height).getContext("2d");
  const capture = mode => {
    pixels.drawImage(canvas, 0, 0);
    for (const [x, y, expected] of [
      [1, 1, "0,255,0,255"],
      [63, 63, mode === 3 ? "0,0,255,255" : "0,255,0,255"],
    ]) {
      const actual = String(pixels.getImageData(x, y, 1, 1).data);
      if (actual !== expected) throw Error(`Mode ${mode} output at ${x},${y}: ${actual}`);
    }
  };
  const clock = () => performance.now();
  const mark = mode => { phase = mode; };
  let timings, clears, presents;
  try {
    timings = await probe.measure_d3d11_constant_ranges(alignment, clock, mark);
    clears = await probe.measure_d3d11_clear_views(canvas, clock, mark, capture);
    presents = await probe.measure_d3d11_shared_present(canvas, clock, mark, capture);
  } finally {
    for (const undo of restore) undo();
    probe.free();
  }
  if (errors.length) throw Error(errors.join("\n"));
  const afterTrim = counters[5];
  if (afterTrim.constantBindGroups !== 1 || afterTrim.uploadBytes || afterTrim.mapRequests) {
    throw Error(`Expected one binding recreation after Trim: ${JSON.stringify(afterTrim)}`);
  }
  const draws = 10_000;
  const scenarios = ["fixed", "rotating-16-ranges"].map((name, mode) => {
    const counts = counters[mode];
    for (const key of [
      "bufferAllocations", "pipelineVariants", "bufferWrites", "textureWrites",
      "bufferCopies", "bufferBytesCopied", "textureCopies", "computePasses", "mapRequests",
    ]) {
      if (counts[key] !== 0) throw Error(`${name}: unexpected ${key} = ${counts[key]}`);
    }
    if (!counts.renderPasses || !counts.constantGroupBinds ||
        counts.constantBindGroups) {
      throw Error(`${name}: unexpected pass/binding counts: ${JSON.stringify(counts)}`);
    }
    const ringdx = Array.from({ length: draws }, (_, draw) => {
      const i = (mode * draws + draw) * 2;
      return [timings[i], timings[i + 1]];
    });
    return {
      name, ringdx,
      stats: {
        draws, ringRanges: 16, offsetAlignmentBytes: alignment,
        ...counts, drawsReusingConstantGroup: draws - counts.constantBindGroups,
      },
    };
  });
  for (const [mode, name] of [[2, "full-clear-view"], [3, "partial-clear-view"], [4, "keyed-shared-present"]]) {
    const counts = counters[mode];
    if (counts.mapRequests || (mode === 4 && counts.uploadBytes)) {
      throw Error(`${name}: unexpected transfers: ${JSON.stringify(counts)}`);
    }
    const entries = mode === 4 ? 32 : 256;
    const ringdx = Array.from({ length: entries }, (_, item) =>
      mode === 4
        ? [presents[item * 2], presents[item * 2 + 1]]
        : [clears[(mode - 2) * entries + item]],
    );
    scenarios.push({
      name, ringdx, stats: { operations: entries, ...counts },
      timingFields: mode === 4 ? ["acceptMs", "gpuCompleteMs"] : ["clearEncodeUs"],
    });
  }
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
