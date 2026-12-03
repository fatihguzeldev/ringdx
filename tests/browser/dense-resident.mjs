import init, { setup } from "./generated/browser_fixture.js";

let maps = 0, dispatches = 0, groups = 0;
const map = GPUBuffer.prototype.mapAsync;
const dispatch = GPUComputePassEncoder.prototype.dispatchWorkgroups;
GPUBuffer.prototype.mapAsync = function (...args) {
  ++maps;
  return map.apply(this, args);
};
GPUComputePassEncoder.prototype.dispatchWorkgroups = function (...sizes) {
  ++dispatches;
  groups += sizes.reduce((a,b)=>a*b,1);
  return dispatch.apply(this, sizes);
};

try {
  await init();
  const probe = await setup(document.querySelector("#ring"));
  const scenarios = [];
  const options = new URLSearchParams(location.search);
  const cases = [[96, false, 8, 1], [192, false, 8, 4], [384, true, 1, 4]];
  if (options.has("stress")) cases.push([3840, true, 1, 4], [3840, true, 8, 4]);
  for (const [size, max, samples, patches] of cases) {
    const before = [dispatches,groups];
    const [timings, passed] = await probe.measure_resident_tessellation(size,max,samples,patches,Number(options.get("samples")),()=>performance.now(),()=>maps);
    const name = [size,max?64:9,samples,patches].join("/");
    const stats = { passed, dispatches: dispatches-before[0], groups: groups-before[1] };
    scenarios.push({ name, stats, ringdx:timings.map(t=>[t]) });
  }
  await fetch("/result",{method:"POST",body:JSON.stringify({data:{browser:navigator.userAgent, adapter:"headless Chrome", timingFields:["duration"], scenarios}})});
} catch (error) {
  await fetch("/result",{method:"POST",body:JSON.stringify({error:String(error)})});
}
