import init, { setup } from "./generated/browser_fixture.js";

async function run() {
  await init();
  const limit = 4 << 20;
  const checks = [];
  // WebGPU may grant more than requested. Clamp the reported storage binding
  // limit during negotiation so the renderer must page its scratch allocations.
  const limits = GPUSupportedLimits.prototype;
  const key = "maxStorageBufferBindingSize";
  const desc = Object.getOwnPropertyDescriptor(limits, key);
  Object.defineProperty(limits, key, {
    ...desc, get() { return Math.min(limit, desc.get.call(this)); },
  });
  const constrained = await setup(document.querySelector("#ring")).finally(() => {
    Object.defineProperty(limits, key, desc);
  });
  // The small storage profile cannot expose the indexed tessellation feature
  // level. Its full-profile control crosses the per-draw scratch budget via
  // 32 maximum-factor patches, with cuts and a trailing partial patch.
  const full = await setup(document.createElement("canvas"));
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
    for (const [probe, name, ...args] of [
      [constrained, "verify_geometry_gpu_indirect", () => counts.submit ?? 0],
      [full, "verify_gpu_indexed_stream_output"],
      [full, "verify_opaque_passthrough_adjacency", () => counts.mapAsync ?? 0],
      [full, "verify_opaque_indexed_tessellation", () => counts.mapAsync ?? 0, 131],
    ]) {
      counts = {};
      await fetch("/progress", { method: "POST", body: name });
      await probe[name](...args);
      if (!counts.submit || !counts.mapAsync) throw Error("missing GPU work in " + name);
      checks.push({ name, constrained: probe === constrained, status: "passed", counts });
    }
    return { browser: navigator.userAgent, constrainedBindingBytes: limit, checks, scenarios: [] };
  } finally {
    for (const undo of restore) undo();
    constrained.free();
    full.free();
  }
}

try {
  const data = await run();
  await fetch("/result", { method: "POST", body: JSON.stringify({ data }) });
} catch (error) {
  await fetch("/result", { method: "POST", body: JSON.stringify({ error: String(error), stack: error.stack }) });
}
