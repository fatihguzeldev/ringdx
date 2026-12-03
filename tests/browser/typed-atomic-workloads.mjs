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
  const createTexture = GPUDevice.prototype.createTexture;
  const createView = GPUTexture.prototype.createView;
  const copyTextureToTexture = GPUCommandEncoder.prototype.copyTextureToTexture;
  const scenarios = [];
  let maps = 0;
  let stagingBytes = 0;
  let uploadedLayerBytes = 0;
  let publishedLayerBytes = 0;
  let shadowTextures = 0;
  let shadowViews = 0;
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
  GPUDevice.prototype.createTexture = function (descriptor) {
    if (descriptor.label === "Direct3D layered typed UAV") shadowTextures++;
    return createTexture.call(this, descriptor);
  };
  GPUTexture.prototype.createView = function (descriptor) {
    if (this.label === "Direct3D layered typed UAV") shadowViews++;
    return createView.call(this, descriptor);
  };
  GPUCommandEncoder.prototype.copyTextureToTexture = function (source, destination, extent) {
    const bytes = extent.width * extent.height * (extent.depthOrArrayLayers ?? 1) * 4;
    if (destination.texture.label === "Direct3D layered typed UAV") uploadedLayerBytes += bytes;
    if (source.texture.label === "Direct3D layered typed UAV") publishedLayerBytes += bytes;
    return copyTextureToTexture.call(this, source, destination, extent);
  };
  try {
    for (const [large, floatExchange, layerReuse] of [
      [false, false, false], [true, false, false], [true, true, false], [true, false, true],
    ]) {
      maps = 0;
      stagingBytes = 0;
      uploadedLayerBytes = 0;
      publishedLayerBytes = 0;
      shadowTextures = 0;
      shadowViews = 0;
      const start = performance.now();
      await probe.verify_d3d11_dependent_typed_uav_graphics(large, floatExchange, layerReuse, () => maps);
      if (large === (stagingBytes !== 0)) {
        throw Error(`Unexpected typed atomic staging for ${large ? "large" : "small"} textures: ${stagingBytes}`);
      }
      const layerBytes = 8192 * 5462 * 4;
      if (layerReuse && (shadowTextures !== 3 || shadowViews !== 6 || uploadedLayerBytes !== 7 * layerBytes || publishedLayerBytes !== 18 * layerBytes)) {
        throw Error(`Expected three shadows for two binding sets, six cold layer uploads and one invalidated layer upload, got ${shadowTextures} shadows, ${shadowViews} views and ${uploadedLayerBytes}/${publishedLayerBytes} bytes`);
      }
      scenarios.push({
        name: layerReuse ? "layer-reuse-with-gpu-invalidation" : floatExchange
          ? "above-buffer-capacity-float-exchange" : large ? "above-buffer-capacity" : "buffer-path",
        ringdx: [[performance.now() - start]],
        stats: {
          boundUavBytes: large ? 8192 * 5462 * 2 * 4 * 3 : 8 * 8 * 2 * 4 * 3,
          atomicBufferBytes: stagingBytes,
          uploadedLayerBytes,
          publishedLayerBytes,
          shadowTextures,
          shadowViews,
          mapsIncludingExplicitObservations: maps,
          hiddenMaps: 0,
        },
      });
    }
    maps = 0;
    stagingBytes = 0;
    const start = performance.now();
    await probe.verify_typed_uav_pressure_pixel(() => maps);
    scenarios.push({
      name: "mixed-typed-uav-pixel-binding-pressure",
      ringdx: [[performance.now() - start]],
      stats: { atomicBufferBytes: stagingBytes, mapsIncludingExplicitObservations: maps, hiddenMaps: 0 },
    });
  } finally {
    GPUTexture.prototype.createView = createView;
    GPUDevice.prototype.createTexture = createTexture;
    GPUCommandEncoder.prototype.copyTextureToTexture = copyTextureToTexture;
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
