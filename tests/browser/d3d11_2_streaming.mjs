import init, { setup } from "./generated/browser_fixture.js";
import { gpuTimers } from "./gpu-time.mjs";

const timingFields = ["mappingMs", "writeMs", "drawEncodeMs", "frameEncodeMs"];
const filterPass = "Direct3D modern draws";
const page = 64 << 10;
const textureBytesPerTexel = {
  r8unorm: 1, rg8unorm: 2, rgba8unorm: 4, bgra8unorm: 4, rgba32uint: 16,
};
const atlasLabel = label => label?.includes("atlas");
const tiledLabel = label => /\b(?:tiled?|sparse|atlas)\b/.test(label ?? "");

async function measure(probe, sparse, warm, samples) {
  let frame = null;
  const tiledViews = new WeakMap();
  const tiledGroups = new WeakMap();
  const frameAtlasTextures = new Set();
  const counts = {
    passes: 0, waits: 0, hiddenMaps: 0, readbackBytes: 0, explicitMaps: 0,
    computePasses: 0, tiledEncoders: 0, tiledBufferAllocations: 0, tiledBindings: 0, tiledDrawBindings: 0,
    textureAllocationBytes: 0, maxTextureAllocationBytes: 0, atlasAllocations: 0, maxAtlasPixelBytes: 0,
    physicalPages: 0, physicalBytes: 0, bufferAllocationBytes: 0,
    freshFrameNonPageBufferBytes: Array(warm + samples).fill(0),
    frameBoundAtlasTextureBytes: Array(warm + samples).fill(0),
    pageAllocations: Array(warm + samples).fill(0),
    bufferBytesByLabel: {},
  };
  function bind(group) {
    const textures = tiledGroups.get(group);
    if (frame === null || !textures) return false;
    counts.tiledBindings++;
    for (const texture of textures) {
      if (!atlasLabel(texture.label) || frameAtlasTextures.has(texture)) continue;
      frameAtlasTextures.add(texture);
      counts.frameBoundAtlasTextureBytes[frame] +=
        texture.width * texture.height * texture.depthOrArrayLayers * texture.sampleCount *
        textureBytesPerTexel[texture.format];
    }
    return true;
  }
  const hooks = [
    [GPUDevice.prototype, "createTexture", ({ format, size, sampleCount = 1, label }) => {
      const [width, height] = Array.isArray(size) ? size : [size.width, size.height];
      const layers = (Array.isArray(size) ? size[2] : size.depthOrArrayLayers) ?? 1;
      const bytes = width * height * layers * sampleCount * (textureBytesPerTexel[format] ?? 0);
      counts.textureAllocationBytes += bytes;
      counts.maxTextureAllocationBytes = Math.max(counts.maxTextureAllocationBytes, bytes);
      if (sparse && width >= 16384 && height >= 16384) throw Error("full virtual texture backing allocated");
      if (atlasLabel(label)) counts.atlasAllocations++;
      if (label === "Direct3D sampled resource atlas")
        counts.maxAtlasPixelBytes = Math.max(counts.maxAtlasPixelBytes, bytes);
    }],
    [GPUDevice.prototype, "createBuffer", ({ label = "unlabelled", size }) => {
      counts.bufferAllocationBytes += size;
      counts.bufferBytesByLabel[label] = (counts.bufferBytesByLabel[label] ?? 0) + size;
      if (tiledLabel(label)) counts.tiledBufferAllocations++;
      if (label === "Direct3D physical tile page") {
        counts.physicalPages++;
        counts.physicalBytes += size;
        if (frame !== null) counts.pageAllocations[frame]++;
      } else if (frame !== null) {
        counts.freshFrameNonPageBufferBytes[frame] += size;
      }
    }],
    [GPUTexture.prototype, "createView", function (view) {
      if (tiledLabel(this.label)) tiledViews.set(view, this);
    }, true],
    [GPUDevice.prototype, "createBindGroup", (group, { label, entries }) => {
      const textures = [];
      let tiled = tiledLabel(label);
      for (const { resource } of entries) {
        const texture = tiledViews.get(resource);
        if (texture) textures.push(texture);
        tiled ||= tiledLabel(resource.buffer?.label);
      }
      if (tiled || textures.length) tiledGroups.set(group, textures);
    }, true],
    [GPUDevice.prototype, "createCommandEncoder", ({ label } = {}) => {
      if (frame !== null && tiledLabel(label)) counts.tiledEncoders++;
    }],
    [GPUCommandEncoder.prototype, "beginComputePass", () => {
      if (frame !== null) counts.computePasses++;
    }],
    [GPUCommandEncoder.prototype, "beginRenderPass", ({ label }) => {
      if (frame !== null && label === filterPass) counts.passes++;
    }],
    [GPURenderPassEncoder.prototype, "setBindGroup", (_, group) => {
      if (bind(group)) counts.tiledDrawBindings++;
    }],
    [GPUComputePassEncoder.prototype, "setBindGroup", (_, group) => { bind(group); }],
    [GPUQueue.prototype, "onSubmittedWorkDone", () => { if (frame !== null) counts.waits++; }],
    [GPUBuffer.prototype, "mapAsync", function (mode, start = 0, size) {
      if ((mode & GPUMapMode.READ) === 0) return;
      if (frame !== null) counts.hiddenMaps++;
      else {
        counts.explicitMaps++;
        counts.readbackBytes += size ?? this.size - start;
      }
    }],
  ];
  const restore = hooks.map(([prototype, method, record, after]) => {
    const original = prototype[method];
    prototype[method] = function (...args) {
      if (!after) record.apply(this, args);
      const result = original.apply(this, args);
      if (after) record.call(this, result, ...args);
      return result;
    };
    return () => { prototype[method] = original; };
  });
  let trace;
  try {
    trace = await probe.measure_d3d11_2_streaming(sparse, warm + samples, index => {
      if (frame !== index) frameAtlasTextures.clear();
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
        counts.tiledDrawBindings !== counts.passes || counts.computePasses === 0 ||
        counts.frameBoundAtlasTextureBytes.some(bytes => !Number.isFinite(bytes) || bytes <= 0) ||
        counts.pageAllocations[0] !== 2 || counts.pageAllocations.slice(1).some(Boolean))
      throw Error(`unexpected sparse allocation, binding or pass: ${JSON.stringify(counts)}`);
  } else if (counts.tiledBufferAllocations || counts.atlasAllocations || counts.tiledBindings ||
      counts.tiledEncoders || counts.computePasses) {
    throw Error(`dense control used sparse resources or passes: ${JSON.stringify(counts)}`);
  }
  const rows = Array.from({ length: samples }, (_, i) => {
    const at = (warm + i) * timingFields.length;
    return [...trace.slice(at, at + timingFields.length)];
  });
  Object.assign(counts, {
    physicalBytesPerActivePage: sparse ? counts.physicalBytes / 2 : 0,
    maxFreshFrameNonPageBufferBytes: Math.max(...counts.freshFrameNonPageBufferBytes),
    peakFrameBoundAtlasTextureBytes: Math.max(...counts.frameBoundAtlasTextureBytes),
  });
  return { rows, counts };
}

async function measureGpu(probe, timed, sparse, warm, samples) {
  let frame = null;
  const elapsed = { traceFrame: () => frame };
  await timed(() => probe.measure_d3d11_2_streaming(sparse, warm + samples, index => {
    frame = index !== null && index >= warm ? index - warm : null;
    return performance.now();
  }), null, elapsed);
  if (!elapsed.passes) return null;
  const groups = Array.from({ length: samples }, () => []);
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
  const timed = gpuTimers(samples * 16);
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
      workload.gpu = await measureGpu(probe, timed, sparse, warm, samples);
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
