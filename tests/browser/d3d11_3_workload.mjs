import init, { setup } from "./generated/browser_fixture.js";
import { gpuTimers } from "./gpu-time.mjs";

async function run() {
  await init();
  const parameters = new URLSearchParams(location.search);
  const warm = Number(parameters.get("warm") ?? 3);
  const samples = Number(parameters.get("samples") ?? 12);
  if (!Number.isSafeInteger(warm) || warm < 0 || !Number.isSafeInteger(samples) || samples < 1)
    throw Error("Invalid D3D11.3 workload sample counts");
  const batches = warm + samples;
  const rows = (raw, stride) => {
    if (raw.length !== batches * stride) throw Error("D3D11.3 sample count differs");
    return Array.from({ length: samples }, (_, i) => [...raw.slice((warm + i) * stride, (warm + i + 1) * stride)]);
  };
  const clock = () => performance.now();
  const requestDevice = GPUAdapter.prototype.requestDevice;
  const timed = gpuTimers();
  const timestampDevice = GPUAdapter.prototype.requestDevice;
  const errors = [];
  let adapter, features;
  const limits = {};
  GPUAdapter.prototype.requestDevice = async function (...args) {
    const device = await timestampDevice.apply(this, args);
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

  try {
    const scenarios = [];
    for (const size of [64 << 10, 256 << 10, 1 << 20, 4 << 20, 16 << 20]) {
      for (const [mode, path, observedMaps, transferField] of [
        [0, "rgba8-gpu-resident", 1, "copySubmitMs"],
        [1, "nv12-two-plane-cpu-current", 0, "copySubmitMs"],
        [2, "nv12-gpu-luma-cpu-chroma", 1, "lumaClearAndCopiesMs"],
      ]) {
        const measured = rows(await probe.measure_d3d11_3_transfer(size, mode, batches, clock), 6);
        if (measured.some(row => row[5] !== observedMaps))
          throw Error(`Unexpected explicit readbacks for ${path}`);
        scenarios.push({
          name: `versioned-transfer-${path}-${size / 1024}kib`,
          timingFields: ["writeToSubresourceMs", transferField, "mapAndReadMs", "totalMs"],
          ringdx: measured.map(row => row.slice(0, 4)),
          stats: {
            payloadBytes: measured[0][4],
            explicitReadbacks: measured.map(row => row[5]),
            hiddenReadbacks: 0,
          },
        });
      }
    }
    const stateAndFlush = rows(await probe.measure_d3d11_3_state_and_flush(batches, clock), 3);
    scenarios.push({
      name: "rasterizer-state2-retained-cache-hit",
      timingFields: ["createBatchMs"],
      ringdx: stateAndFlush.map(row => row.slice(0, 1)),
      stats: { creates: 1024, hiddenReadbacks: 0 },
    }, {
      name: "flush1-host-event-after-clear",
      timingFields: ["submitMs", "eventRetirementMs"],
      ringdx: stateAndFlush.map(row => row.slice(1)),
      stats: { events: 1, hiddenReadbacks: 0 },
    });
    for (const narrow of [false, true]) {
      const measured = rows(await probe.measure_d3d11_3_typed_loads(narrow, batches, 32, clock), 2);
      const gpu = [];
      if (features.includes("timestamp-query")) {
        for (let i = 0; i < samples; i++) {
          const elapsed = {};
          await timed(() => probe.measure_d3d11_3_typed_loads(narrow, 1, 1, clock), null, elapsed);
          if (typeof elapsed.computeMs !== "number")
            throw Error("Missing GPU timestamps for typed dispatch");
          gpu.push(elapsed.computeMs);
        }
      }
      scenarios.push({
        name: `typed-store-and-dependent-load-${narrow ? "r8uint" : "r32uint"}`,
        timingFields: ["submitBatchMs", "completionMs"],
        ringdx: measured,
        gpu: [[], gpu],
        stats: { dispatchesPerCpuBatch: 32, dispatchesPerGpuSample: 1, hiddenReadbacks: 0 },
      });
    }
    if (errors.length) throw Error(errors.join("\n"));
    return { browser: navigator.userAgent, adapter, features, limits, scenarios };
  } finally {
    probe.free();
  }
}

try {
  await fetch("/result", { method: "POST", body: JSON.stringify({ data: await run() }) });
} catch (error) {
  await fetch("/result", { method: "POST", body: JSON.stringify({ error: String(error), stack: error.stack }) });
}
