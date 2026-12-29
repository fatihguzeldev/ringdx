import init, { setup } from "./generated/browser_fixture.js";

async function run() {
  await init();
  const request = GPUAdapter.prototype.requestDevice;
  const limit = 4 << 20;
  const checks = [];
  let device;
  GPUAdapter.prototype.requestDevice = async function (options) {
    device = await request.call(this, {
      ...options,
      requiredLimits: { ...options.requiredLimits, maxStorageBufferBindingSize: limit },
    });
    if (device.limits.maxStorageBufferBindingSize !== limit) throw Error("unexpected grant");
    return device;
  };
  const probe = await setup(document.querySelector("#ring")).finally(() => {
    GPUAdapter.prototype.requestDevice = request;
  });
  // Count actual work, including the final query readbacks explicitly requested
  // by the Rust checks. Those checks guard the pre-observation interval.
  let counts;
  const restore = [
    [GPUQueue.prototype, "submit"],
    [GPUBuffer.prototype, "mapAsync"],
    [GPUComputePassEncoder.prototype, "dispatchWorkgroups"],
    [GPUComputePassEncoder.prototype, "dispatchWorkgroupsIndirect"],
  ].map(([owner, key]) => {
    const original = owner[key];
    owner[key] = function (...args) {
      counts[key] = (counts[key] ?? 0) + 1;
      return original.apply(this, args);
    };
    return () => { owner[key] = original; };
  });
  try {
    for (const [name, ...args] of [
      ["verify_geometry_gpu_indirect", () => counts.submit ?? 0],
      ["verify_gpu_indexed_stream_output"],
      ["verify_opaque_passthrough_adjacency", () => counts.mapAsync ?? 0],
      ["verify_opaque_indexed_tessellation", () => counts.mapAsync ?? 0, 131],
    ]) {
      counts = {};
      await probe[name](...args);
      if (!counts.submit || !counts.mapAsync) throw Error("missing GPU work in " + name);
      checks.push({ name, status: "passed", counts });
    }
    return { browser: navigator.userAgent, maxStorageBufferBindingSize: limit, checks, scenarios: [] };
  } finally {
    for (const undo of restore) undo();
    probe.free();
  }
}

try {
  const data = await run();
  await fetch("/result", { method: "POST", body: JSON.stringify({ data }) });
} catch (error) {
  await fetch("/result", { method: "POST", body: JSON.stringify({ error: String(error), stack: error.stack }) });
}
