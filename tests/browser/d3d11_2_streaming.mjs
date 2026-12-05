import init, { setup } from "./generated/browser_fixture.js";
import { gpuTimers } from "./gpu-time.mjs";

const timingFields = ["mappingMs", "writeMs", "drawEncodeMs", "frameEncodeMs"];
const filterPass = "Direct3D modern draws";
const page = 64 << 10;
const textureBytesPerTexel = {
  r8unorm: 1, rg8unorm: 2, rgba8unorm: 4, bgra8unorm: 4, rgba32uint: 16,
};

async function measure(probe, sparse, warm, samples) {
  let frame = null;
  const counts = {
    passes: 0, waits: 0, hiddenMaps: 0, readbackBytes: 0, explicitMaps: 0,
    textureAllocationBytes: 0, maxTextureAllocationBytes: 0, atlasAllocations: 0, maxAtlasPixelBytes: 0,
    physicalPages: 0, physicalBytes: 0, bufferAllocationBytes: 0,
    frameBufferBytes: Array(warm + samples).fill(0), pageAllocations: Array(warm + samples).fill(0),
    bufferBytesByLabel: {},
  };
  const hooks = [
    [GPUDevice.prototype, "createTexture", ({ format, size, sampleCount = 1, label }) => {
      const [width, height] = Array.isArray(size) ? size : [size.width, size.height];
      const layers = (Array.isArray(size) ? size[2] : size.depthOrArrayLayers) ?? 1;
      const bytes = width * height * layers * sampleCount * (textureBytesPerTexel[format] ?? 0);
      counts.textureAllocationBytes += bytes;
      counts.maxTextureAllocationBytes = Math.max(counts.maxTextureAllocationBytes, bytes);
      if (sparse && width >= 16384 && height >= 16384) throw Error("full virtual texture backing allocated");
      if (label?.includes("atlas")) counts.atlasAllocations++;
      if (label === "Direct3D sampled resource atlas")
        counts.maxAtlasPixelBytes = Math.max(counts.maxAtlasPixelBytes, bytes);
    }],
    [GPUDevice.prototype, "createBuffer", ({ label = "unlabelled", size }) => {
      counts.bufferAllocationBytes += size;
      counts.bufferBytesByLabel[label] = (counts.bufferBytesByLabel[label] ?? 0) + size;
      if (label === "Direct3D physical tile page") {
        counts.physicalPages++;
        counts.physicalBytes += size;
        if (frame !== null) counts.pageAllocations[frame]++;
      } else if (frame !== null) {
        counts.frameBufferBytes[frame] += size;
      }
    }],
    [GPUCommandEncoder.prototype, "beginRenderPass", ({ label }) => {
      if (frame !== null && label === filterPass) counts.passes++;
    }],
    [GPUQueue.prototype, "onSubmittedWorkDone", () => { if (frame !== null) counts.waits++; }],
    [GPUBuffer.prototype, "mapAsync", (mode, start = 0, size, buffer) => {
      if ((mode & GPUMapMode.READ) === 0) return;
      if (frame !== null) counts.hiddenMaps++;
      else {
        counts.explicitMaps++;
        counts.readbackBytes += size ?? buffer.size - start;
      }
    }],
  ];
  const restore = hooks.map(([prototype, method, record]) => {
    const original = prototype[method];
    prototype[method] = function (...args) {
      if (method === "mapAsync") record(args[0], args[1], args[2], this);
      else record(...args);
      return original.apply(this, args);
    };
    return () => { prototype[method] = original; };
  });
  let trace;
  try {
    trace = await probe.measure_d3d11_2_streaming(sparse, warm + samples, index => {
      frame = index;
      return performance.now();
    });
  } finally {
    for (const undo of restore) undo();
  }
  if (trace.length !== (warm + samples) * timingFields.length || counts.passes !== warm + samples ||
      counts.hiddenMaps !== 0 || counts.waits !== 0 || counts.explicitMaps !== 1 || counts.readbackBytes === 0) {
    throw Error(`unexpected streaming trace: ${JSON.stringify(counts)}`);
  }
  if (sparse) {
    if (counts.physicalPages !== 2 || counts.physicalBytes !== 2 * page ||
        counts.maxAtlasPixelBytes === 0 || counts.maxAtlasPixelBytes > 32 * page ||
        counts.pageAllocations[0] !== 2 || counts.pageAllocations.slice(1).some(Boolean))
      throw Error(`physical tile pages were not reused: ${JSON.stringify(counts)}`);
  } else if (counts.physicalPages !== 0 || counts.atlasAllocations !== 0) {
    throw Error(`dense control allocated sparse resources: ${JSON.stringify(counts)}`);
  }
  const rows = Array.from({ length: samples }, (_, i) => {
    const at = (warm + i) * timingFields.length;
    return [...trace.slice(at, at + timingFields.length)];
  });
  Object.assign(counts, {
    physicalBytesPerActivePage: sparse ? counts.physicalBytes / 2 : 0,
    peakPerFrameBufferAllocationBytes: Math.max(...counts.frameBufferBytes),
  });
  return { rows, counts };
}

async function measureGpu(probe, timed, sparse, frames) {
  let frame = null;
  const elapsed = { traceFrame: () => frame };
  await timed(() => probe.measure_d3d11_2_streaming(sparse, frames, index => {
    frame = index;
    return performance.now();
  }), null, elapsed);
  if (!elapsed.passes) return null;
  const groups = Array.from({ length: frames }, () => []);
  for (const pass of elapsed.passes) groups[pass.frame].push(pass);
  const filterMs = [], frameMs = [];
  for (const passes of groups) {
    const draw = passes.filter(({ label }) => label === filterPass);
    if (draw.length !== 1 || passes[0] === draw[0] || passes.at(-1) !== draw[0])
      throw Error("missing GPU mix or filter timing for streaming frame");
    filterMs.push(draw[0].end - draw[0].start);
    frameMs.push(draw[0].end - passes[0].start);
  }
  const p95 = values => [...values].sort((a, b) => a - b)[Math.ceil(values.length * 0.95) - 1];
  return { filterMs, frameMs, frameP95Ms: p95(frameMs), filterP95Ms: p95(filterMs) };
}

async function run() {
  await init();
  const params = new URLSearchParams(location.search);
  const warm = Number(params.get("warm"));
  const samples = Number(params.get("samples"));
  const reverse = Number(params.get("session")) % 2 !== 0;
  const gpuSamples = Math.min(64, samples);
  const requestDevice = GPUAdapter.prototype.requestDevice;
  const errors = [];
  let adapter, features;
  const limits = {};
  GPUAdapter.prototype.requestDevice = async function (...args) {
    const device = await requestDevice.apply(this, args);
    const { vendor, architecture, description } = this.info;
    adapter = { vendor, architecture, description };
    features = [...device.features];
    for (const name in device.limits) {
      if (typeof device.limits[name] === "number") limits[name] = device.limits[name];
    }
    device.addEventListener("uncapturederror", ({ error }) => errors.push(error.message));
    return device;
  };
  const timed = gpuTimers(gpuSamples * 16);
  let probe;
  try {
    probe = await setup(document.querySelector("#ring"));
  } finally {
    GPUAdapter.prototype.requestDevice = requestDevice;
  }
  try {
    const tier = probe.tiled_resources_tier();
    const result = { browser: navigator.userAgent, adapter, features, limits, tier, timingFields, scenarios: [] };
    if (tier < 2 || limits.maxTextureDimension2D < 16384) {
      result.unavailable = "16K tiled streaming requires tier 2 and a 16384 texture extent";
      return result;
    }
    const runs = new Map();
    for (const sparse of reverse ? [true, false] : [false, true]) {
      const workload = await measure(probe, sparse, warm, samples);
      workload.gpu = await measureGpu(probe, timed, sparse, gpuSamples);
      runs.set(sparse, workload);
    }
    if (errors.length) throw Error(errors.join("\n"));
    const dense = runs.get(false);
    const tiled = runs.get(true);
    result.scenarios.push({
      name: "16K tiled streaming versus equivalent dense filtering",
      baseline: dense.rows,
      ringdx: tiled.rows,
      stats: {
        dense: { ...dense.counts, gpuTiming: dense.gpu },
        tiled: { ...tiled.counts, gpuTiming: tiled.gpu },
      },
      gpu: [dense.gpu?.filterMs ?? [], tiled.gpu?.filterMs ?? []],
    });
    return result;
  } finally {
    probe.free();
  }
}

try {
  const data = await run();
  await fetch("/result", { method: "POST", body: JSON.stringify({ data }) });
} catch (error) {
  await fetch("/result", { method: "POST", body: JSON.stringify({ error: String(error), stack: error.stack }) });
}
