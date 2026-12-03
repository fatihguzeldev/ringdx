import init, { setup } from "./generated/browser_fixture.js";

async function run() {
  await init();
  const adapter = await navigator.gpu.requestAdapter();
  if (!adapter) throw Error("WebGPU adapter unavailable");
  const limits = {
    maxBufferSize: 256 << 20,
    maxStorageBufferBindingSize: 128 << 20,
    maxStorageBuffersPerShaderStage: 8,
    maxStorageTexturesPerShaderStage: 4,
  };
  const requestDevice = GPUAdapter.prototype.requestDevice;
  GPUAdapter.prototype.requestDevice = async function (descriptor) {
    const device = await requestDevice.call(this, {
      ...descriptor,
      requiredLimits: { ...descriptor.requiredLimits, ...limits },
    });
    for (const [limit, expected] of Object.entries(limits)) {
      if (device.limits[limit] !== expected) {
        throw Error(`Expected ${limit}=${expected}, got ${device.limits[limit]}`);
      }
    }
    return device;
  };
  let probe;
  try {
    probe = await setup(document.querySelector("#ring"));
  } finally {
    GPUAdapter.prototype.requestDevice = requestDevice;
  }

  const mapAsync = GPUBuffer.prototype.mapAsync;
  const createBuffer = GPUDevice.prototype.createBuffer;
  const scenarios = [];
  let maps = 0;
  let stagingBytes = 0;
  GPUBuffer.prototype.mapAsync = function (...args) {
    maps++;
    return mapAsync.apply(this, args);
  };
  GPUDevice.prototype.createBuffer = function (descriptor) {
    if (descriptor.label === "Direct3D typed atomic UAV contents") {
      stagingBytes += descriptor.size;
    }
    return createBuffer.call(this, descriptor);
  };
  try {
    for (const [large, floatExchange] of [[false, false], [true, false], [true, true]]) {
      maps = 0;
      stagingBytes = 0;
      const start = performance.now();
      await probe.verify_d3d11_dependent_typed_uav_graphics(large, floatExchange, () => maps);
      if (large === (stagingBytes !== 0)) {
        throw Error(`Unexpected typed atomic staging for ${large ? "large" : "small"} textures: ${stagingBytes}`);
      }
      scenarios.push({
        name: floatExchange ? "above-buffer-capacity-float-exchange" : large ? "above-buffer-capacity" : "buffer-path",
        ringdx: [[performance.now() - start]],
        stats: {
          boundUavBytes: large ? 8192 * 5462 * 2 * 4 * 3 : 8 * 8 * 2 * 4 * 3,
          atomicBufferBytes: stagingBytes,
          mapsIncludingExplicitObservations: maps,
          hiddenMaps: 0,
        },
      });
    }
  } finally {
    GPUDevice.prototype.createBuffer = createBuffer;
    GPUBuffer.prototype.mapAsync = mapAsync;
    probe.free();
  }
  return {
    browser: navigator.userAgent,
    adapter: { vendor: adapter.info.vendor, architecture: adapter.info.architecture },
    features: [...adapter.features],
    limits,
    timingFields: ["endToEndMs"],
    scenarios,
  };
}

try {
  await fetch("/result", { method: "POST", body: JSON.stringify({ data: await run() }) });
} catch (error) {
  await fetch("/result", { method: "POST", body: JSON.stringify({ error: String(error) }) });
}
