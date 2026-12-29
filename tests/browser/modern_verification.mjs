// Isolated page. Measure the command path before the explicit validation reads.
import { verifyFixedTessellation } from "./tessellation.mjs";
import init, { setup, tessellation_mesh_sources } from "./generated/browser_fixture.js";
import { gpuTimers } from "./gpu-time.mjs";

const send = (path, body) => fetch(path, { method: "POST", body });
const checks = [], records = [], errors = [];
let active, start, mapCount = 0, submits = 0, offsets = 0;
function phase(name) {
  const now = performance.now();
  if (active) {
    active.ms = now - start;
    records.push(active);
  }
  active = name ? { name } : undefined;
  start = now;
}
function count(key, value = 1) {
  if (active) active[key] = (active[key] || 0) + value;
}
function instrument(cls, method, record) {
  const original = cls.prototype[method];
  cls.prototype[method] = function (...args) {
    record(...args);
    return original.apply(this, args);
  };
}
function observe() {
  for (const method of ["createTexture", "createBindGroup", "createRenderPipeline",
    "createComputePipeline", "createShaderModule", "createRenderPipelineAsync",
    "createComputePipelineAsync", "createCommandEncoder"]) {
    instrument(GPUDevice, method, () => count(method));
  }
  instrument(GPUDevice, "createBuffer", ({size,label}) => {
    if (label==="Direct3D indirect draw system offsets") offsets++;
    count("createBuffer");
    count("allocatedBytes", size);
    if (active) active.largestBuffer = Math.max(active.largestBuffer || 0, size);
  });
  for (const method of ["beginRenderPass", "beginComputePass", "copyTextureToTexture",
    "copyTextureToBuffer", "copyBufferToTexture"]) {
    instrument(GPUCommandEncoder, method, () => count(method));
  }
  instrument(GPUCommandEncoder, "copyBufferToBuffer", (src, offset, dest, start, length) => {
    count("copyBufferToBuffer");
    count("copiedBytes", length ?? src.size - offset);
    if (dest.usage & GPUBufferUsage.MAP_READ) count("stagingBytes", length);
  });
  instrument(GPUBuffer, "mapAsync", mode => {
    if (mode & GPUMapMode.READ) { mapCount++; count("readMaps"); }
  });
  instrument(GPUQueue, "writeBuffer", (_, offset, data, first, length) => {
    count("writeBuffer");
    count("uploadedBytes", length == null ? data.byteLength : length * (data.BYTES_PER_ELEMENT ?? 1));
  });
  for (const method of ["submit", "writeTexture", "onSubmittedWorkDone"]) {
    instrument(GPUQueue, method, () => {
      if (method==="submit") submits++;
      count(method);
    });
  }
}
async function check(name, work) {
  await send("/progress", name);
  try {
    await work();
    checks.push({name, status:"passed"});
  } catch(error) {
    errors.push(name+" "+String(error));
  } finally {
    phase("");
  }
}
function distribution() {
  const ordinary = records.filter(r=>!r.timestampRun);
  const frames = [];
  for (const [i,r] of ordinary.entries()) {
    if (r.name!=="on12 direct2d warm") continue;
    if (ordinary[i+1]?.name!=="on12 present" || ordinary[i+2]?.name!=="on12 completion")
      throw Error("missing shared frame completion");
    frames.push({name:"on12 warm through completion",ms:r.ms+ordinary[i+1].ms+ordinary[i+2].ms});
  }
  if (frames.length!==21) throw Error("missing shared frames");
  const samples = ordinary.concat(frames);
  return Array.from(new Set(samples.map(r=>r.name)), name => {
    const values = samples.filter(r=>r.name===name).map(r=>r.ms).sort((a,b)=>a-b);
    const quantile = q=>values[Math.ceil(q*values.length)-1];
    return {name, n:values.length, p50ms:quantile(.5), p95ms:quantile(.95)};
  });
}

async function deviceLimits(adapter) {
  const results = [];
  for (const required of [undefined, 16384]) {
    // Current WebGPU allows one logical device per adapter object. Select
    // the same physical adapter with the same options for the second run.
    const candidate = required ? await navigator.gpu.requestAdapter() : adapter;
    if (candidate.info.vendor !== adapter.info.vendor ||
        candidate.info.architecture !== adapter.info.architecture ||
        candidate.info.device !== adapter.info.device ||
        candidate.limits.maxTextureDimension2D !== adapter.limits.maxTextureDimension2D)
      throw Error("adapter changed");
    const d = await candidate.requestDevice(required ? {requiredLimits:{maxTextureDimension2D:required}} : {});
    const limit = d.limits.maxTextureDimension2D;
    if (limit !== (required ?? 8192)) throw Error("unexpected texture limit "+limit);
    for (const width of [8192, 16384]) {
      d.pushErrorScope("validation");
      const tex = d.createTexture({size:[width,1], format:"rgba8unorm", usage:GPUTextureUsage.COPY_DST});
      const error = await d.popErrorScope();
      tex.destroy();
      results.push({required:required??null,limit,width,error:error?.message??null});
      if (!!error !== (width > limit)) throw Error("texture validation "+JSON.stringify(results));
    }
    d.destroy();
  }
  return results;
}

async function inheritedDraws(probe, canvas) {
  const fields = ["submit", "beginRenderPass", "beginComputePass", "allocatedBytes",
    "copiedBytes", "stagingBytes", "copyTextureToTexture", "readMaps"];
  const rows = [];
  for (const revision of [false,true]) {
    let measuring = false;
    const clock = busy => {
      if (busy !== measuring) phase(busy ? (revision ? "10.1 inherited" : "10.0 inherited") : "");
      measuring = busy;
      return performance.now();
    };
    // Warm each API once for both fixed and alternating render state.
    const first = records.length;
    await probe.measure_d3d10_guest(canvas, revision, 1, 4, clock);
    rows.push(records.slice(first+2).map(r=>fields.map(k=>r[k]??0)));
  }
  if (rows[0].length!==6 || JSON.stringify(rows[0])!==JSON.stringify(rows[1]))
    throw Error("10.1 inherited cost "+JSON.stringify({fields,rows}));
}

async function run() {

  const adapter = await navigator.gpu.requestAdapter();
  if (!adapter) throw Error("WebGPU unavailable");
  const limitTrials = await deviceLimits(adapter);
  await init();
  await check("D3D11 adjacent fractional patch reference",()=>verifyFixedTessellation(tessellation_mesh_sources()));
  observe();
  const timed = gpuTimers(16384);
  const requested = GPUAdapter.prototype.requestDevice;
  let device;
  GPUAdapter.prototype.requestDevice = async function (...args) {
    device = await requested.apply(this, args);
    device.addEventListener("uncapturederror", ({error})=>errors.push(error.message));
    return device;
  };
  const probe = await setup(document.querySelector("#ring"));
  const canvas = document.createElement("canvas");
  canvas.width = canvas.height = 4;
  const timings = {};
  const tessellate = async() => {
    for(const patches of [2,128]) {
      phase("11 HS DS x"+patches);
      const [,samples] = await probe.measure_resident_tessellation(
        new Uint32Array([32,64,1,patches]),1,()=>performance.now(),()=>mapCount);
      active.coveredSamples = samples;
      phase("");
    }
  };
  await check("D3D11 patch scratch",tessellate);
  await check("D3D11 conditional remapping",async()=>{
    if (!await probe.verify_tiled_buffer_reads(()=>mapCount)) throw Error("Tier 2 required");
    await probe.verify_tiled_texture_sampling();
  });
  await check("D3D10 guest both revisions", ()=>probe.verify_d3d10_guest(canvas));
  await check("D3D10 inherited WebGPU traffic",()=>inheritedDraws(probe,canvas));
  await check("D3D10 GS output counts",()=>probe.measure_d3d10_geometry(phase));
  await check("D3D11.1 context replay",()=>probe.verify_modern_constant_slots());
  await check("D3D11 shared NV12 views",()=>probe.verify_d3d11_shared_video_planes());
  await check("D3D11 paired occlusion", ()=>probe.verify_d3d11_occlusion(()=>mapCount));
  await check("D3D11 layered UAV and clip boundaries",async()=>{
    await probe.verify_opaque_layered_pixel_fences(()=>mapCount);
    await probe.verify_d3d11_clip_distances(()=>mapCount);
    await probe.verify_d3d11_centroid_helper_lanes();
  });
  await check("D3D11 wide and signed indirect arguments", async()=>{
    await probe.verify_modern_indirect_draw(()=>offsets);
    await probe.verify_opaque_indexed_missing_vertex_elements();
    await probe.verify_geometry_gpu_indirect(()=>submits);
    await probe.verify_gpu_indexed_stream_output();
    await probe.verify_opaque_passthrough_adjacency(()=>mapCount);
    await probe.verify_opaque_tessellation_statistics();
    await probe.verify_d3d11_uav_counters();
  });
  await check("D3D11 indexed and resident packets", ()=>probe.measure_d3d11_commands(phase, 100000));
  await check("D3D12 descriptors, PSOs and fences", ()=>probe.measure_d3d12_commands(phase,10000,4));
  await check("D3D11on12 D2D composition swapchain", ()=>probe.verify_11on12_d2d_present(phase));
  await check("D3D12 12.1 stages and optional paths",()=>probe.measure_d3d12_stages(phase));
  for (const [label,work] of [
    ["tessellation",tessellate],
    ["10",()=>probe.measure_d3d10_geometry(phase)],
    ["stages",()=>probe.measure_d3d12_stages(phase)],
    ["11",()=>probe.measure_d3d11_commands(phase,10000)],
    ["12",()=>probe.measure_d3d12_commands(phase,10000,1)],
  ]) {
    await check("GPU timestamps "+label, async()=>{
      const extra = { traceFrame: ()=> active?.name };
      const first = records.length;
      const renderMs = await timed(work, null, extra);
      for (const record of records.slice(first)) record.timestampRun = true;
      timings[label] = { renderMs, computeMs: extra.computeMs, passes: extra.passes };
    });
  }
  for (const r of records) {
    if (r.name.startsWith("on12 direct2d") &&
        (r.readMaps || r.stagingBytes || r.copyTextureToTexture || r.copyBufferToBuffer || r.copyTextureToBuffer))
      throw Error("11on12 D2D intermediate copy "+JSON.stringify(r));
    if (r.name.startsWith("resident ") && (r.readMaps || r.stagingBytes || r.onSubmittedWorkDone))
      throw Error("unrequested CPU sync "+JSON.stringify(r));
    if (r.name.startsWith("11 setters") && Object.keys(r).some(k=>!["name","ms","timestampRun"].includes(k)))
      throw Error("setter-only GPU traffic "+JSON.stringify(r));
  }
  if (errors.length) throw Error(errors.join("\n"));
  const limits = {};
  for (const key in device.limits) limits[key]=device.limits[key];
  return {browser:navigator.userAgent,limitTrials,adapter:adapter.info.vendor+" "+adapter.info.architecture,
    features:Array.from(device.features),limits,checks,records,timings,distribution:distribution(),scenarios:[]};
}

const uncaught = new Promise((_,reject)=>{
  addEventListener("error",event=>reject(event.error ?? Error(event.message)));
  addEventListener("unhandledrejection",({reason})=>reject(reason));
});
Promise.race([run(),uncaught]).then(data=>send("/result", JSON.stringify({data}))).catch(error=>send("/result",JSON.stringify({
  error:String(error),stack:error?.stack,checks,errors,tail:records.slice(-3),
})));
