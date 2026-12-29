import init, {setup} from "./generated/browser_fixture.js";
import {gpuTimers} from "./gpu-time.mjs";

const clock = () => performance.now();
const timingFields = ["encodeMs", "endDrawMs", "queueWaitMs", "frameMs"];
const columns = [...timingFields, "packAllocations", "packBytes", "packPeak",
  "submitAllocations", "submitBytes", "submitPeak", "draws", "renderPasses",
  "geometryUploaded", "textureUploaded", "textureUploads", "glyphMisses",
  "decodedPixels", "geometryPacked", "geometryReused", "cachedIndexedBytes"];
const names = ["quads-10000", "glyphs-1000", "paths-500", "layer-4k",
  "commands-1000", "commands-100000", "windows-64", "effects-4k", "blur-4k",
  "realizations-10000", "transforms-50000", "mixed-list", "sprites",
  "sprite-update", "mesh-zoom", "source-8k", "blend-4k", "glyphs-10000",
  "emoji-5000", "color-20000"];

function observers() {
  const devices = [], adapters = [], errors = [], requests = [];
  const requestAdapter = GPU.prototype.requestAdapter;
  const restore = [() => {GPU.prototype.requestAdapter = requestAdapter;}];
  GPU.prototype.requestAdapter = async function (...args) {
    const adapter = await requestAdapter.apply(this, args);
    requests.push(adapter);
    return adapter;
  };
  const original = GPUAdapter.prototype.requestDevice;
  const timed = gpuTimers(4096);
  const timingRequest = GPUAdapter.prototype.requestDevice;
  GPUAdapter.prototype.requestDevice = async function (...args) {
    if (devices.length) {
      const options = args[0] ?? {};
      args[0] = {...options, requiredLimits:{...options.requiredLimits, maxTextureDimension2D:8192}};
    }
    const device = await timingRequest.apply(this, args);
    devices.push(device);
    const {vendor, architecture, description} = this.info;
    adapters.push({vendor, architecture, description});
    device.addEventListener("uncapturederror", ({error}) => errors.push(error.message));
    return device;
  };
  restore.push(() => {GPUAdapter.prototype.requestDevice = original;});
  let row;
  function observe(prototype, method, record) {
    const operation = prototype[method];
    prototype[method] = function (...args) {
      if (row) record(row, ...args);
      return operation.apply(this, args);
    };
    restore.push(() => {prototype[method] = operation;});
  }
  observe(GPUQueue.prototype, "submit", r => r.submits++);
  observe(GPUDevice.prototype, "createRenderPipeline", r => r.pipelines++);
  observe(GPUDevice.prototype, "createComputePipeline", r => r.pipelines++);
  observe(GPUDevice.prototype, "createShaderModule", r => r.shaders++);
  observe(GPUCommandEncoder.prototype, "copyTextureToBuffer", r => r.readbacks++);
  observe(GPUCommandEncoder.prototype, "copyTextureToTexture", r => r.textureCopies++);
  observe(GPUQueue.prototype, "writeTexture", (r, dst, data, layout, extent) => {
    r.uploadRects++;
    r.uploadPixels += (extent.width ?? extent[0]) * (extent.height ?? extent[1] ?? 1);
  });
  observe(GPUDevice.prototype, "createTexture", (r, {size, format, sampleCount = 1}) => {
    const width = size.width ?? size[0], height = size.height ?? size[1] ?? 1;
    const bytes = {r8unorm: 1, rgba16float: 8, rgba32float: 16}[format] ?? 4;
    r.newTextureBytes += width * height * sampleCount * bytes * (size.depthOrArrayLayers ?? size[2] ?? 1);
    r.textures++;
  });
  observe(GPUCommandEncoder.prototype, "beginRenderPass", (r, descriptor) => {
    r.passLabels.push(descriptor.label ?? "");
  });
  return {
    devices, requests, adapters, errors, timed,
    counters: () => ({shaders:row.shaders, pipelines:row.pipelines, uploads:row.uploadRects}),
    dispose: () => restore.reverse().forEach(undo => undo()),
    measure: async op => {
      row = {submits: 0, pipelines: 0, shaders: 0, readbacks: 0, textureCopies: 0,
        uploadRects: 0, uploadPixels: 0, newTextureBytes: 0, textures: 0, passLabels: []};
      try {
        const result = await op();
        return {row, result};
      } finally {
        row = null;
      }
    }
  };
}

async function run() {
  await init();
  const params = new URLSearchParams(location.search);
  const warm = Number(params.get("warm")), samples = Number(params.get("samples"));
  const monitor = observers();
  const probe = await setup();
  try {
    const device = monitor.devices[0];
    const features = [...device.features], limits = {};
    for (const key in device.limits) if (typeof device.limits[key] === "number") limits[key] = device.limits[key];
    const scenarios = [];
    for (const name of names) {
      await fetch("/progress", {method:"POST", body:name});
      const [createMs, createCalls, createBytes, createPeak] = await probe.prepare(name, clock);
      const frames = [], gpu = [];
      for (let i=0;i<=warm+samples;i++) {
        let measurement, gpuMs;
        if (i === 0 && features.includes("timestamp-query")) {
          const extra = {};
          const ms = await monitor.timed(async () => {
            measurement = await monitor.measure(() => probe.frame(clock));
          }, null, extra);
          if (ms === null) throw Error(name+" missing cold GPU time");
          gpuMs = ms + extra.computeMs;
        } else {
          measurement = await monitor.measure(() => probe.frame(clock));
        }
        const {row, result} = measurement;
        if (i === 0) row.gpuMs = gpuMs;
        if (result.length !== columns.length) throw Error("Unexpected canvas counter count");
        columns.forEach((k,j) => row[k] = result[j]);
        if (row.readbacks || row.submits !== 1 || !row.draws) throw Error(name+" submission "+JSON.stringify(row));
        if (i && (row.glyphMisses || row.decodedPixels))
          throw Error(name+" unexpected warm miss "+JSON.stringify(row));
        if (i && (name.startsWith("commands-") || name === "quads-10000") && row.packAllocations > 16)
          throw Error(name+" replay allocated per command "+JSON.stringify(row));
        if (i && ["realizations-10000","transforms-50000","sprites","paths-500"].includes(name)
            && (row.geometryUploaded || row.textureUploaded)) throw Error(name+" warm upload "+JSON.stringify(row));
        frames.push(row);
      }
      const pixels = [...await probe.verify_result(name)];
      if (features.includes("timestamp-query")) {
        for (let i=0; i<samples;i++) {
          const extra = {};
          const ms = await monitor.timed(() => probe.frame(clock), null, extra);
          if (ms === null) throw Error(name+" missing GPU time");
          gpu.push(ms + extra.computeMs);
        }
      }
      if (monitor.errors.length) throw Error(name + ": " + monitor.errors.join("\n"));
      const rows = frames.slice(1+warm);
      scenarios.push({name, pixels, ringdx:rows.map(r=>timingFields.map(k=>r[k])),gpu:[[],gpu],
        stats:{createMs,createCalls,createBytes,createPeak,cold:frames[0],rows}});
    }
    const {row:copies, result:checks} = await monitor.measure(() => probe.canvas_checks(clock));
    const effects = await probe.verify_effects();
    const oracles = {
      copies,
      // For each direction: pending, retained and final resident counts,
      // followed by the first and two repeated Map durations.
      shift:[...checks.slice(0,12)], fringe:checks[12], min:[...checks.slice(13,17)],
      add:[...checks.slice(17,21)], coloredTextPixels:[...checks.slice(21)],
      artisticModes:26,
      precisionPassesAndHalo:[...effects.slice(0,12)],
      colorContexts:[...effects.slice(12,32)], trilinear:[...effects.slice(32)]
    };
    const phases = [];
    const requested = monitor.requests.length;
    const {result} = await monitor.measure(() => probe.replace_device(async () => {
      device.destroy();
      await device.lost;
    }, () => phases.push(monitor.counters())));
    const generation = {columns:["maxTexture2D", "publicLevel", "resourceTier", "firstUpload", "warmUpload"],
      phases, before:[...result.slice(0,5)], after:[...result.slice(5)],
      requests:monitor.requests.length, adapters:monitor.adapters};
    if (monitor.requests.length <= requested || monitor.devices.length !== 2 ||
        monitor.devices[1].limits.maxTextureDimension2D !== 8192 ||
        monitor.requests.at(-1) === monitor.requests[requested-1] ||
        phases[0].shaders !== phases[1].shaders || phases[0].pipelines !== phases[1].pipelines ||
        phases[2].shaders <= phases[1].shaders || phases[2].pipelines <= phases[1].pipelines ||
        phases[2].shaders !== phases[3].shaders || phases[2].pipelines !== phases[3].pipelines)
      throw Error("GPU generation "+JSON.stringify(generation));
    if (monitor.errors.length) throw Error(monitor.errors.join("\n"));
    return {browser:navigator.userAgent, generation, oracles, adapter:monitor.adapters[0], features, limits, timingFields, scenarios};
  } finally {
    probe.free();
    monitor.dispose();
  }
}
try {
  await fetch("/result", {method:"POST",body:JSON.stringify({data:await run()})});
} catch (error) {
  await fetch("/result", {method:"POST",body:JSON.stringify({error:String(error),stack:error.stack})});
}
