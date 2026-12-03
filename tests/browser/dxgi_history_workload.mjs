import init, { setup } from "./generated/browser_fixture.js";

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
      const rows = await probe.measure_dxgi_history(canvas, kind, warm, samples, () => performance.now());
      scenarios.push({
        name: `${width}x${height}-${name}`,
        ringdx: Array.from({ length: samples }, (_, index) => [rows[index * 2], rows[index * 2 + 1]]),
        stats: {
          historyCopyBytesPerFrame: rows[2 * samples] / samples,
          internalReadbacks: rows[2 * samples + 1],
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
