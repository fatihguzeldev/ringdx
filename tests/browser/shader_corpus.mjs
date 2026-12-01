import init, { corpus_shader } from "./generated/browser_fixture.js";

async function run() {
  await init();
  const adapter = await navigator.gpu?.requestAdapter();
  if (!adapter) throw Error("no WebGPU adapter");
  const device = await adapter.requestDevice();
  const count = Number(new URLSearchParams(location.search).get("samples"));
  if (!Number.isInteger(count) || count < 1 || count > 4096)
    throw Error("invalid shader corpus size");
  const rows = [];
  const buffers = [
    {
      arrayStride: 16,
      attributes: [
        { shaderLocation: 0, offset: 0, format: "float32x3" },
        { shaderLocation: 1, offset: 12, format: "unorm8x4" },
      ],
    },
  ];
  try {
    for (let i = 0; i < count; i++) {
      const start = performance.now();
      const code = corpus_shader(i);
      const translated = performance.now();
      const module = device.createShaderModule({ code });
      const desc = {
        layout: "auto",
        vertex: { module, entryPoint: "vertex_main", buffers },
        fragment: {
          module,
          entryPoint: "pixel_main",
          targets: [{ format: "bgra8unorm" }],
        },
      };
      await device.createRenderPipelineAsync(desc);
      const cold = performance.now();
      await device.createRenderPipelineAsync(desc);
      rows.push([
        translated - start,
        cold - translated,
        performance.now() - cold,
      ]);
    }
    return {
      browser: navigator.userAgent,
      adapter: {
        vendor: adapter.info.vendor,
        architecture: adapter.info.architecture,
      },
      features: [...adapter.features],
      timingFields: ["translateMs", "firstPipelineMs", "repeatPipelineMs"],
      scenarios: [{ name: "d3d8-executable-shader-corpus", ringdx: rows }],
    };
  } finally {
    device.destroy();
  }
}
try {
  const data = await run();
  await fetch("/result", { method: "POST", body: JSON.stringify({ data }) });
} catch (e) {
  await fetch("/result", {
    method: "POST",
    body: JSON.stringify({ error: String(e), stack: e.stack }),
  });
}
