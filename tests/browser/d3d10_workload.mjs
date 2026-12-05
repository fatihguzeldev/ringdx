import init, { setup } from "./generated/browser_fixture.js";

const colors = [1, 4];
const fields = ["changingBlend", "recordMs", "flushMs", "queueCompletionMs", "submissions", "renderPasses", "pipelineCacheEntriesAdded", "geometryBytesUploaded"];

function percentiles(rows) {
  return Object.fromEntries(fields.slice(1, 4).map(field => {
    const samples = rows.map(row => row[field]).sort((a, b) => a - b);
    return [field, Object.fromEntries([50, 95, 99].map(rank => [
      `p${rank}`, samples[Math.ceil(samples.length * rank / 100) - 1],
    ]))];
  }));
}

async function run() {
  await init();
  const params = new URLSearchParams(location.search);
  const warm = Number(params.get("warm") ?? 3);
  const samples = Number(params.get("samples") ?? 30);
  if (!Number.isInteger(warm) || warm < 0 || !Number.isInteger(samples) || samples < 1)
    throw Error("invalid D3D10 workload sample counts");

  const adapter = await navigator.gpu?.requestAdapter();
  if (!adapter) throw Error("no WebGPU adapter");
  const gpu = await adapter.requestDevice();
  const errors = [];
  gpu.addEventListener("uncapturederror", ({ error }) => errors.push(error.message));
  const canvas = document.createElement("canvas");
  canvas.width = canvas.height = 4;
  const probe = await setup(gpu, canvas);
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
      for (const targets of revision1 ? colors : [1]) {
        const batch = await probe.measure_d3d10_guest(canvas, revision1, targets, warm + samples, clock);
        const rows = Array.from({ length: 2 * samples }, (_, index) =>
          Object.fromEntries(fields.map((field, column) => [
            field, batch[(2 * warm + index) * fields.length + column],
          ])));
        if (maps || errors.length || rows.some(row => !Number.isFinite(row.recordMs)))
          throw Error(JSON.stringify({ maps, errors, rows }));
        scenarios.push({
          revision: revision1 ? "10.1" : "10.0",
          targets,
          steady: percentiles(rows.filter(row => !row.changingBlend)),
          alternatingBlend: percentiles(rows.filter(row => row.changingBlend)),
          rows,
        });
      }
    }
    return { drawsPerBatch: 10_000, guestBits: 64, maps, scenarios };
  } finally {
    GPUBuffer.prototype.mapAsync = originalMap;
    probe.free();
    gpu.destroy();
  }
}

try {
  const data = await run();
  await fetch("/result", { method: "POST", body: JSON.stringify({ data }) });
} catch (error) {
  await fetch("/result", { method: "POST", body: JSON.stringify({ error: String(error), stack: error.stack }) });
}
