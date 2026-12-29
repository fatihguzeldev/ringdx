import init, { setup, setup_programmed } from "./generated/browser_fixture.js";
import { pairedFrames, pairedGpu } from "./paired.mjs";
import { gpuTimers } from "./gpu-time.mjs";

const names = [
  "d3d8-fvf-and-pixel-shader-10000",
  "d3d9-single-material-10000",
  "d3d9-alternating-pipelines-4096",
  "d3d9-instanced-1000",
  "d3d9-dynamic-wrap",
  "d3d8-dynamic-wrap",
  "d3d9-render-to-texture-1080p",
  "d3d9-managed-stream",
];
const calls = [10000, 10000, 4096, 1000, 1, 1, 1, 1];
const timingFields = [
  "frameCallMs",
  "submitCallMs",
  "queueCompletionMs",
  "frameThroughQueueCompletionMs",
  "cpuThroughSubmitMs",
];
const counterNames = [
  "submissions",
  "passes",
  "draws",
  "geometryUploadBytes",
  "geometryMirrorBytes",
  "surfaceUploadBytes",
];

function reference(device, mode) {
  const dims = mode === 6 ? [1920, 1080] : [8, 8],
    instance = mode === 3,
    streaming = [4, 5, 7].includes(mode);
  const image = device.createTexture({
    size: dims,
    format: "bgra8unorm",
    usage: GPUTextureUsage.RENDER_ATTACHMENT | GPUTextureUsage.COPY_SRC,
  });
  const view = image.createView();
  const bytes = new ArrayBuffer(60),
    vertices = new DataView(bytes);
  (instance
    ? [
        [-1, 1],
        [3, 1],
        [-1, -3],
      ]
    : [
        [0, 0],
        [dims[0] * 2, 0],
        [0, dims[1] * 2],
      ]
  ).forEach(([x, y], i) => {
    [x, y, 0.5, 1].forEach((v, c) =>
      vertices.setFloat32(i * 20 + c * 4, v, true),
    );
    vertices.setUint32(i * 20 + 16, 0xff1e5080, true);
  });
  const vb = device.createBuffer({
    size: streaming || mode <= 2 ? 240 : 60,
    usage: GPUBufferUsage.VERTEX | GPUBufferUsage.COPY_DST,
  });
  for (let i = 0; i < (mode <= 2 ? 4 : 1); i++)
    device.queue.writeBuffer(vb, 60 * i, bytes);
  let ib, colors;
  if (instance) {
    ib = device.createBuffer({
      size: 8,
      usage: GPUBufferUsage.INDEX | GPUBufferUsage.COPY_DST,
    });
    device.queue.writeBuffer(ib, 0, new Uint16Array([0, 1, 2, 0]));
    colors = device.createBuffer({
      size: 8,
      usage: GPUBufferUsage.VERTEX | GPUBufferUsage.COPY_DST,
    });
    device.queue.writeBuffer(
      colors,
      0,
      new Uint32Array([0xff1e5080, 0xff1e5080]),
    );
  }
  const code = device.createShaderModule({
    code: `
struct V { @builtin(position) p:vec4f, @location(0) c:vec4f };
@vertex fn vs(@location(0) p:vec4f,@location(1) c:vec4f)->V{
    let dim=vec2f(${dims.join(",")}); let clip=${instance ? "p" : "vec4f(p.x*2./dim.x-1.,1.-p.y*2./dim.y,p.z,1.)"};
    return V(clip+vec4f(1./dim.x,-1./dim.y,0,0),c.bgra);
}
@fragment fn fs(v:V)->@location(0) vec4f{return v.c;}
@fragment fn fs_alt(v:V)->@location(0) vec4f{return v.c;}`,
  });
  const pos = { shaderLocation: 0, offset: 0, format: "float32x4" };
  const color = {
    shaderLocation: 1,
    offset: instance ? 0 : 16,
    format: "unorm8x4",
  };
  const layouts = instance
    ? [
        { arrayStride: 20, attributes: [pos] },
        { arrayStride: 4, stepMode: "instance", attributes: [color] },
      ]
    : [{ arrayStride: 20, attributes: [pos, color] }];
  let pipelines;
  function pipeline(alt) {
    return device.createRenderPipeline({
      layout: "auto",
      vertex: { module: code, entryPoint: "vs", buffers: layouts },
      fragment: {
        module: code,
        entryPoint: alt ? "fs_alt" : "fs",
        targets: [{ format: "bgra8unorm" }],
      },
    });
  }
  let encoder;
  return {
    frame(f) {
      const alternates = mode === 0 || mode === 2;
      if (!pipelines)
        pipelines = alternates
          ? [pipeline(false), pipeline(true)]
          : [pipeline(false)];
      const slot = streaming ? f % 4 : 0;
      if (streaming) {
        for (let i = 0; i < 3; i++)
          vertices.setUint32(
            20 * i + 16,
            Math.floor(f / 4) % 2 == 0 ? 0xff1e5080 : 0xffbe4a03,
            true,
          );
        device.queue.writeBuffer(vb, 60 * slot, bytes);
      }
      encoder = device.createCommandEncoder();
      const pass = encoder.beginRenderPass({
        colorAttachments: [{ view, loadOp: "load", storeOp: "store" }],
      });
      pass.setPipeline(pipelines[0]);
      pass.setVertexBuffer(0, vb);
      if (instance) {
        pass.setIndexBuffer(ib, "uint16");
        pass.setVertexBuffer(1, colors);
      }
      for (let i = 0; i < calls[mode]; i++) {
        if (alternates && i) pass.setPipeline(pipelines[i % 2]);
        if (instance) pass.drawIndexed(3, 2);
        else pass.draw(3, 1, mode <= 2 ? (i % 4) * 3 : slot * 3);
      }
      pass.end();
    },
    submit() {
      device.queue.submit([encoder.finish()]);
    },
    wait() {
      return device.queue.onSubmittedWorkDone();
    },
    async verify() {
      const pitch = Math.ceil((4 * dims[0]) / 256) * 256;
      const buffer = device.createBuffer({
        size: pitch * dims[1],
        usage: GPUBufferUsage.MAP_READ | GPUBufferUsage.COPY_DST,
      });
      const e = device.createCommandEncoder();
      e.copyTextureToBuffer(
        { texture: image },
        { buffer, bytesPerRow: pitch },
        dims,
      );
      device.queue.submit([e.finish()]);
      await buffer.mapAsync(GPUMapMode.READ);
      const b = new Uint8Array(buffer.getMappedRange());
      for (let y = 0; y < dims[1]; y++)
        for (let x = 0; x < dims[0]; x++) {
          const o = pitch * y + 4 * x;
          if (
            b[o] !== vertices.getUint8(16) ||
            b[o + 1] !== vertices.getUint8(17) ||
            b[o + 2] !== vertices.getUint8(18) ||
            b[o + 3] !== 255
          )
            throw Error(
              "raw image mismatch " + [mode, x, y, ...b.slice(o, o + 4)],
            );
        }
      buffer.unmap();
      buffer.destroy();
    },
    free() {
      image.destroy();
      vb.destroy();
      ib?.destroy();
      colors?.destroy();
    },
  };
}
async function run() {
  await init();
  const adapter = await navigator.gpu.requestAdapter(),
    timers = adapter.features.has("timestamp-query") ? gpuTimers() : null;
  const device = await adapter.requestDevice();
  const params = new URLSearchParams(location.search),
    warm = +params.get("warm"),
    samples = +params.get("samples"),
    scenarios = [];
  for (const [mode, name] of names.entries()) {
    const raw = reference(device, mode),
      bridge = await setup_programmed(mode);
    const paths = [raw, bridge],
      cold = [];
    const frame = (p, i) => p.frame(i),
      submit = (p) => p.submit();
    const checked = async (p) => {
      const t0 = performance.now();
      frame(p, 0);
      const t1 = performance.now();
      submit(p);
      const t2 = performance.now();
      await p.wait();
      const t3 = performance.now();
      const t4 = performance.now();
      await p.verify();
      return {
        prepareMs: t1 - t0,
        submitMs: t2 - t1,
        queueMs: t3 - t2,
        readbackAndValidateMs: performance.now() - t4,
      };
    };
    for (const p of paths) cold.push(await checked(p));
    const pair = {
      paths,
      warm,
      samples: [4, 5, 7].includes(mode) ? Math.max(100, samples) : samples,
      frame,
      submit,
      counterNames,
    };
    const { rows, stats } = await pairedFrames(pair);
    stats.pipelineCacheDelta = stats.cachedPipelinesAfter - stats.cachedPipelinesBefore;
    if (stats.pipelineCacheDelta) throw Error(name + " grew its pipeline cache after warmup");
    const gpu = timers
      ? await pairedGpu(pair, timers)
      : [[], []];
    for (const p of paths) await p.verify();
    if (
      stats.draws !== calls[mode] * pair.samples ||
      stats.passes !== pair.samples
    )
      throw Error(name + " draw counts " + JSON.stringify(stats));
    if (![4, 5, 7].includes(mode) && stats.geometryUploadBytes !== 0)
      throw Error(name + " resident geometry uploaded on warm draw");
    if ([4, 5, 7].includes(mode)) {
      if (stats.geometryUploadBytes > 60 * pair.samples)
        throw Error(name + " uploaded unrelated ring slots");
      for (const p of paths) {
        for (const i of [0, 4, 1, 5]) {
          p.frame(i);
          p.submit();
          await p.wait();
          await p.verify();
        }
      }
    }
    if (mode === 0) {
      const original = GPUBuffer.prototype.mapAsync;
      let maps = 0;
      GPUBuffer.prototype.mapAsync = function (...args) {
        maps++;
        return original.apply(this, args);
      };
      try {
        const [draws, readbacks] = await bridge.verify_process8(() => maps);
        stats.process8 = { producer: "CPU", draws, readbacks, validationMaps: maps };
      } finally {
        GPUBuffer.prototype.mapAsync = original;
      }
    }
    if (mode === 1)
      stats.profileColorsBGRA = Array.from(await bridge.verify_precision9());
    scenarios.push({
      name,
      baseline: rows[0],
      ringdx: rows[1],
      gpu,
      stats,
      cold,
      pixels: mode === 6 ? 1920 * 1080 : 64,
    });
    bridge.free();
    raw.free();
  }
  const interop = await setup(document.createElement("canvas"));
  try {
    await interop.verify_d3d9_shared_texture();
  } finally {
    interop.free();
  }
  device.destroy();
  return {
    browser: navigator.userAgent,
    adapter: adapter.info.toJSON?.() ?? {
      vendor: adapter.info.vendor,
      architecture: adapter.info.architecture,
    },
    sharedTextureAfterFlush: true,
    features: [...adapter.features],
    timingFields,
    scenarios,
  };
}
try {
  const data = await run();
  await fetch("/result", { method: "POST", body: JSON.stringify({ data }) });
} catch (e) {
  await fetch("/result", {
    method: "POST",
    body: JSON.stringify({ error: String(e), stack: e.stack }),
  });
}
