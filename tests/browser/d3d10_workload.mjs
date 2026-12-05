import init, { setup } from "./generated/browser_fixture.js";

const timingFields = ["recordMs", "flushMs", "queueCompletionMs"];
const countFields = ["submissions", "renderPasses", "pipelineCacheEntriesAdded", "geometryBytesUploaded"];
const fields = 1 + timingFields.length + countFields.length;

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
