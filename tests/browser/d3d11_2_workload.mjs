import init, { setup } from "./generated/browser_fixture.js";

const timingFields = ["recordMs", "submitMs", "completionMs", "replayMs"];

async function run() {
  await init();
  const params = new URLSearchParams(location.search);
  const warm = Number(params.get("warm"));
  const samples = Number(params.get("samples"));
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
  const methods = [
    [GPUCommandEncoder.prototype, "insertDebugMarker"],
    [GPUQueue.prototype, "submit"],
    [GPUDevice.prototype, "createBuffer"],
    [GPUBuffer.prototype, "mapAsync"],
  ];
  let counts;
  const record = [
    label => {
      counts.markers++;
      counts.firstLabel ??= label;
      counts.lastLabel = label;
    },
    () => counts.submissions++,
    desc => counts.allocatedBufferBytes += desc.size,
    () => counts.mapRequests++,
  ];
  const restore = methods.map(([prototype, method], index) => {
    const original = prototype[method];
    prototype[method] = function (...args) {
      if (counts) record[index](...args);
      return original.apply(this, args);
    };
    return () => { prototype[method] = original; };
  });
  const scenario = async (name, operation, check) => {
    const ringdx = [], stats = [];
    for (let sample = 0; sample < warm + samples; sample++) {
      counts = { markers: 0, submissions: 0, allocatedBufferBytes: 0, mapRequests: 0 };
      const values = await operation();
      const results = counts;
      counts = undefined;
      const replay = check(values, results);
      if (sample < warm) continue;
      ringdx.push([values[0], values[1], values[2], replay]);
      stats.push(results);
    }
    return { name, ringdx, stats };
  };
  const clock = () => performance.now();
  try {
    const scenarios = [];
    for (const [workload, name] of ["annotations-disabled", "annotations-enabled", "options1", "map-default-buffer"].entries()) {
      scenarios.push(await scenario(name,
        () => probe.measure_d3d11_2_guest(workload, clock),
        ([,,, guestLabelReads, readbacks], result) => {
          if (result.mapRequests !== Number(workload === 3))
            throw Error(`${name}: unexpected map count ${result.mapRequests}`);
          if (workload === 0 && (guestLabelReads || result.markers || result.submissions))
            throw Error(`disabled annotations issued work: ${JSON.stringify(result)}`);
          if (workload === 1 && (result.markers !== 10000 || result.submissions !== 1 ||
              result.firstLabel !== "D3D11 marker draw (0)" || result.lastLabel !== "D3D11 marker draw (9999)"))
            throw Error(`unexpected marker order or submission count: ${JSON.stringify(result)}`);
          Object.assign(result, { guestLabelReads, readbacks, calls: workload < 3 ? 10000 : 1 });
          return 0;
        }));
    }
    if (probe.tiled_resources_tier() >= 2) {
      for (const texture of [false, true]) {
        scenarios.push(await scenario(texture ? "tiled-texture-playback" : "tiled-buffer-playback",
          () => probe.measure_d3d11_2_remaps(texture, clock),
          ([,,, replayMs, copiedBytes], result) => {
            if (result.mapRequests) throw Error("sparse remap requested a hidden map");
            Object.assign(result, { copiedBytes, physicalPages: 2 });
            return replayMs;
          }));
      }
    }
    if (errors.length) throw Error(errors.join("\n"));
    return { browser: navigator.userAgent, adapter, features, limits, timingFields, scenarios };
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
