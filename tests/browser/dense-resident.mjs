import init, { setup } from "./generated/browser_fixture.js";

let maps = 0, dispatches = 0, groups = 0, residentDirectDraws = 0;
const createBuffer = GPUDevice.prototype.createBuffer;
GPUDevice.prototype.createBuffer = function (descriptor) {
  if (descriptor.label === "Direct3D binned tessellation arguments") ++residentDirectDraws;
  return createBuffer.call(this, descriptor);
};
const map = GPUBuffer.prototype.mapAsync;
const dispatch = GPUComputePassEncoder.prototype.dispatchWorkgroups;
GPUBuffer.prototype.mapAsync = function (...args) {
  ++maps;
  return map.apply(this, args);
};
GPUComputePassEncoder.prototype.dispatchWorkgroups = function (...sizes) {
  ++dispatches;
  groups += sizes.reduce((total, size) => total * size, 1);
  return dispatch.apply(this, sizes);
};

try {
  await init();
  const probe = await setup(document.querySelector("#ring"));
  const scenarios = [];
  const options = new URLSearchParams(location.search);
  const cases = [[192, 1, 1, 32], [96, 9, 8, 1], [192, 9, 8, 4], [384, 64, 1, 4], [192, 64, 1, 32]];
  if (options.has("stress")) cases.push([3840, 64, 1, 4], [3840, 64, 8, 4], [3840, 64, 8, 12]);
  for (const scenario of cases) {
    const before = [dispatches, groups, residentDirectDraws];
    const [timings, passed] = await probe.measure_resident_tessellation(
      new Uint32Array(scenario),
      Number(options.get("samples")),
      () => performance.now(),
      () => maps,
    );
    const direct = residentDirectDraws - before[2];
    if (scenario[0] === 3840 && scenario[3] > 4 && direct !== 1) {
      throw Error("Oversized direct tessellation did not use resident bins");
    }
    const stats = { passed, dispatches: dispatches - before[0], groups: groups - before[1], residentDirectDraws: direct };
    scenarios.push({ name: scenario.join("/"), stats, ringdx: timings.map(t => [t]) });
  }
  const data = { browser: navigator.userAgent, adapter: "headless Chrome", timingFields: ["duration"], scenarios };
  await fetch("/result", { method: "POST", body: JSON.stringify({ data }) });
} catch (error) {
  await fetch("/result", { method: "POST", body: JSON.stringify({ error: String(error) }) });
}
