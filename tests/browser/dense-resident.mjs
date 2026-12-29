import init, { setup } from "./generated/browser_fixture.js";

let maps = 0, stats;
const buffers = new WeakMap();
const groups = new WeakMap();
const active = new Set();
function hook(type, name, observe) {
  const original = type.prototype[name];
  type.prototype[name] = function (...args) {
    const result = original.apply(this, args);
    observe(result, ...args);
    return result;
  };
}
hook(GPUBuffer, "mapAsync", () => ++maps);
hook(GPUDevice, "createBuffer", (buffer, { size, label = "" }) => {
  buffers.set(buffer, { size, label });
  if (stats) {
    stats.bufferBytes += size;
    if (label === "Direct3D binned tessellation arguments") ++stats.residentDirectDraws;
  }
});
hook(GPUDevice, "createBindGroup", (group, { entries }) => {
  groups.set(group, entries.map(e => e.resource.buffer).filter(b => b && buffers.has(b)));
});
for (const type of [GPUComputePassEncoder, GPURenderPassEncoder]) {
  hook(type, "setBindGroup", (_, index, group) => {
    for (const buffer of groups.get(group) ?? []) active.add(buffer);
  });
}
hook(GPUQueue, "submit", () => {
  if (stats) {
    ++stats.submissions;
    // Peak unique bound buffer capacity in one submission. This includes
    // reused scratch, not just buffers newly allocated during the sample.
    let bound = 0, scratch = 0;
    for (const buffer of active) {
      const { size, label } = buffers.get(buffer);
      bound += size;
      if (/register storage|scratch|tessellation|software |raster|binning|window/i.test(label)) scratch += size;
    }
    stats.peakBoundBytes = Math.max(stats.peakBoundBytes, bound);
    stats.peakScratchBytes = Math.max(stats.peakScratchBytes, scratch);
  }
  active.clear();
});
hook(GPUCommandEncoder, "copyBufferToBuffer", (_, src, from, dst, to, size) => {
  if (stats) stats.copyBytes += size;
});
hook(GPUCommandEncoder, "beginComputePass", () => { if (stats) ++stats.computePasses; });
hook(GPUCommandEncoder, "beginRenderPass", () => { if (stats) ++stats.renderPasses; });
hook(GPUComputePassEncoder, "dispatchWorkgroupsIndirect", () => { if (stats) ++stats.indirectDispatches; });
hook(GPUComputePassEncoder, "dispatchWorkgroups", (_, ...sizes) => {
  if (stats) {
    ++stats.dispatches;
    stats.groups += sizes.reduce((total, size) => total * size, 1);
  }
});

try {
  await init();
  const probe = await setup(document.querySelector("#ring"));
  const scenarios = [];
  const options = new URLSearchParams(location.search);
  const cases = [[96, 9, 1, 0], [192, 1, 1, 32], [96, 9, 8, 1], [192, 9, 8, 4], [384, 64, 1, 4], [192, 64, 1, 32]];
  if (options.has("stress")) cases.push([3840, 64, 1, 4], [3840, 64, 8, 4], [3840, 64, 8, 12]);
  for (const scenario of cases) {
    const name = scenario.join("/");
    await fetch("/progress", { method: "POST", body: name });
    stats = { dispatches: 0, groups: 0, indirectDispatches: 0, residentDirectDraws: 0, submissions: 0,
      computePasses: 0, renderPasses: 0, copyBytes: 0, bufferBytes: 0, peakBoundBytes: 0, peakScratchBytes: 0 };
    const [timings, passed] = await probe.measure_resident_tessellation(
      new Uint32Array(scenario), Number(options.get("samples")), () => performance.now(), () => maps,
    );
    if (scenario[0] === 3840 && scenario[3] > 4 && stats.residentDirectDraws !== 1)
      throw Error("Oversized direct tessellation did not use resident bins");
    stats.passed = passed;
    stats.firstMs = timings.shift();
    stats.queryMs = timings.pop();
    scenarios.push({ name, stats, ringdx: timings.map(t => [t]) });
  }
  const data = { browser: navigator.userAgent, timingFields: ["submitThroughCompletionMs"], scenarios };
  await fetch("/result", { method: "POST", body: JSON.stringify({ data }) });
} catch (error) {
  await fetch("/result", { method: "POST", body: JSON.stringify({ error: String(error) }) });
}
