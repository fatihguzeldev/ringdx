import init, { setup } from "./generated/browser_fixture.js";

const timingFields = ["recordMs", "flushMs", "queueCompletionMs"];
const countFields = ["submissions", "renderPasses", "pipelineCacheEntriesAdded", "geometryBytesUploaded"];
const fields = 1 + timingFields.length + countFields.length;

async function measureTextures(probe, canvas, clock, warm, samples) {
  const counters = [
    [GPUQueue.prototype, "submit", "queueSubmissions", () => 1],
    [GPUCommandEncoder.prototype, "beginRenderPass", "gpuRenderPasses", () => 1],
    [GPUCommandEncoder.prototype, "beginComputePass", "gpuComputePasses", () => 1],
    [GPUDevice.prototype, "createShaderModule", "shaderModulesCreated", () => 1],
    [GPUDevice.prototype, "createRenderPipeline", "renderPipelinesCreated", () => 1],
    [GPUDevice.prototype, "createComputePipeline", "computePipelinesCreated", () => 1],
    [GPUDevice.prototype, "createBuffer", "allocatedBufferBytes", ([desc]) => desc.size],
    [GPUCommandEncoder.prototype, "copyBufferToBuffer", "bufferCopyBytes",
      ([source, offset, , , size]) => size ?? source.size - offset],
  ];
  const counterFields = counters.map(([, , name]) => name);
  let active;
  const measurements = [];
  const restore = counters.map(([prototype, method, name, value]) => {
    const original = prototype[method];
    prototype[method] = function (...args) {
      if (active) active[name] += value(args);
      return original.apply(this, args);
    };
    return () => { prototype[method] = original; };
  });
  const time = measuring => {
    if (measuring && !active) active = Object.fromEntries(counterFields.map(name => [name, 0]));
    const now = clock(measuring);
    if (!measuring) {
      measurements.push(active);
      active = undefined;
    }
    return now;
  };
  const batches = 1 + warm + samples;
  try {
    const raw = await probe.measure_d3d10_1_texture_workloads(canvas, batches, time);
    if (raw.length !== fields * measurements.length || active)
      throw Error("D3D10.1 texture workload did not finish recording its batches");
    const byKind = new Map();
    for (const [index, counters] of measurements.entries()) {
      const [kind, ...values] = raw.slice(index * fields, (index + 1) * fields);
      const row = {
        times: values.slice(0, timingFields.length),
        counts: {
          ...Object.fromEntries(countFields.map((name, i) => [name, values[timingFields.length + i]])),
          ...counters,
        },
      };
      if (!byKind.has(kind)) byKind.set(kind, []);
      byKind.get(kind).push(row);
    }
    if ([0, 1, 4].some(kind => !byKind.has(kind)))
      throw Error("D3D10.1 workload omitted cube shadows or a required RGBA8 sample count");
    return [...byKind].map(([kind, rows]) => {
      if (!Number.isInteger(kind) || kind < 0 || kind > 32 || rows.length !== batches)
        throw Error("invalid D3D10.1 texture workload sample set");
      const [cold, ...steady] = rows;
      const measured = steady.slice(warm);
      return {
        name: kind === 0 ? "d3d10.1-cube-array-shadow" : `d3d10.1-rgba8-${kind}x-coverage`,
        ringdx: measured.map(({ times }) => times),
        stats: {
          ...Object.fromEntries([...countFields, ...counterFields].map(
            name => [name, measured.map(({ counts }) => counts[name])],
          )),
          cold: {
            ...Object.fromEntries(timingFields.map((name, i) => [name, cold.times[i]])),
            ...cold.counts,
          },
        },
      };
    });
  } finally {
    for (const undo of restore.reverse()) undo();
  }
}

async function run() {
  await init();
  const params = new URLSearchParams(location.search);
  const warm = Number(params.get("warm") ?? 3);
  const samples = Number(params.get("samples") ?? 30);
  if (!Number.isInteger(warm) || warm < 0 || !Number.isInteger(samples) || samples < 1)
    throw Error("invalid D3D10 workload sample counts");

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
  let probe;
  try {
    probe = await setup(document.querySelector("#ring"));
  } finally {
    GPUAdapter.prototype.requestDevice = requestDevice;
  }
  const canvas = document.createElement("canvas");
  canvas.width = canvas.height = 4;
  const originalMap = GPUBuffer.prototype.mapAsync;
  let measuring = false;
  let maps = 0;
  GPUBuffer.prototype.mapAsync = function (...args) {
    if (measuring) maps++;
    return originalMap.apply(this, args);
  };
  const clock = active => {
    measuring = active;
    return performance.now();
  };
  try {
    const scenarios = [];
    for (const revision1 of [false, true]) {
      for (const targets of revision1 ? [1, 4] : [1]) {
        const raw = await probe.measure_d3d10_guest(canvas, revision1, targets, warm + samples, clock);
        if (maps || errors.length || raw.length !== 2 * (warm + samples) * fields)
          throw Error(JSON.stringify({ maps, errors, samples: raw.length / fields }));
        const measured = Array.from({ length: 2 * samples }, (_, i) =>
          [...raw.slice((2 * warm + i) * fields, (2 * warm + i + 1) * fields)]);
        const revision = revision1 ? "10.1" : "10.0";
        for (const changing of [0, 1]) {
          const rows = measured.filter(row => row[0] === changing);
          scenarios.push({
            name: `d3d${revision}-${targets}rtv-${changing ? "alternating" : "steady"}`,
            ringdx: rows.map(row => row.slice(1, 1 + timingFields.length)),
            stats: Object.fromEntries(countFields.map((field, i) => [
              field, rows.map(row => row[1 + timingFields.length + i]),
            ])),
          });
        }
      }
    }
    scenarios.push(...await measureTextures(probe, canvas, clock, warm, samples));
    if (maps || errors.length)
      throw Error(JSON.stringify({ maps, errors }));
    return {
      browser: navigator.userAgent, adapter, features, limits, timingFields,
      drawsPerBatch: 10_000, guestBits: 64, maps, scenarios,
    };
  } finally {
    GPUBuffer.prototype.mapAsync = originalMap;
    probe.free();
  }
}

try {
  const data = await run();
  await fetch("/result", { method: "POST", body: JSON.stringify({ data }) });
} catch (error) {
  await fetch("/result", { method: "POST", body: JSON.stringify({ error: String(error), stack: error.stack }) });
}
