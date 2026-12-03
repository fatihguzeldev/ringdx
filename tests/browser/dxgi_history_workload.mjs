import init, { setup } from "./generated/browser_fixture.js";

async function recordHistory(probe, canvas, kind, warm, samples) {
  const operations = [
    [GPUDevice.prototype, "createTexture", "textureAllocations"],
    [GPUCommandEncoder.prototype, "beginRenderPass", "renderPasses"],
    [GPUBuffer.prototype, "mapAsync", "mapRequests"],
  ];
  let measuring = false;
  const counters = {};
  const restore = operations.map(([owner, method, counter]) => {
    const original = owner[method];
    counters[counter] = 0;
    owner[method] = function (...args) {
      if (measuring) counters[counter]++;
      return original.apply(this, args);
    };
    return () => { owner[method] = original; };
  });
  try {
    const rows = await probe.measure_dxgi_history(canvas, kind, warm, samples, active => {
      measuring = active;
      return performance.now();
    });
    if (counters.mapRequests) throw Error("DXGI history issued a GPU map");
    return { rows, counters };
  } finally {
    for (const undo of restore) undo();
  }
}

try {
  await init();
  const query = new URLSearchParams(location.search);
  const warm = Math.max(4, Number(query.get("warm")));
  const samples = Number(query.get("samples"));
  const probe = await setup(document.querySelector("#ring"));
  const scenarios = [];
  for (const [width, height] of [[640, 480], [3840, 2160]]) {
    for (const [kind, name] of ["full", "dirty", "dirty-and-scroll"].entries()) {
      const canvas = document.createElement("canvas");
      canvas.width = width;
      canvas.height = height;
      const { rows, counters } = await recordHistory(probe, canvas, kind, warm, samples);
      scenarios.push({
        name: `${width}x${height}-${name}`,
        ringdx: Array.from({ length: samples }, (_, index) => [rows[index * 2], rows[index * 2 + 1]]),
        stats: {
          historyCopyBytesPerFrame: rows[2 * samples] / samples,
          internalReadbacks: rows[2 * samples + 1],
          ...counters,
        },
      });
    }
  }
  for (const [width, height] of [[1920, 1080], [3840, 2160]]) {
    const canvas = document.createElement("canvas");
    canvas.width = width;
    canvas.height = height;
    const rows = await probe.measure_dxgi_desktop_capture(canvas, warm, samples, () => performance.now());
    scenarios.push({
      name: `${width}x${height}-capture`,
      ringdx: Array.from({ length: samples }, (_, index) => [rows[index * 2], rows[index * 2 + 1]]),
      stats: {
        captureCopyBytesPerFrame: rows[2 * samples] / samples,
        internalReadbacks: rows[2 * samples + 1],
      },
    });
  }
  await fetch("/result", { method: "POST", body: JSON.stringify({ data: {
    browser: navigator.userAgent,
    timingFields: ["preparationMs", "retirementObservationMs"],
    scenarios,
  } }) });
} catch (error) {
  await fetch("/result", { method: "POST", body: JSON.stringify({ error: String(error), stack: error.stack }) });
}
