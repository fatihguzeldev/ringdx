import init, { setup_programmed } from "./generated/browser_fixture.js";
import { pairedFrames, pairedGpu } from "./paired.mjs";
import { gpuTimers } from "./gpu-time.mjs";

async function capture(mode) {
  const hooks = [],
    resources = [],
    ids = new Map(),
    byDraw = [],
    offsets = new Map();
  let targetPass,
    device,
    pending = [],
    passDescriptor;
  function wrap(proto, name, observe) {
    const previous = proto[name];
    proto[name] = function (...args) {
      return observe.call(this, previous, args);
    };
    hooks.push(() => {
      proto[name] = previous;
    });
  }
  function arg(value) {
    if (value === undefined) return "undefined";
    if (typeof value === "number")
      return Number.isFinite(value) ? String(value) : "undefined";
    if (typeof value === "string") return JSON.stringify(value);
    if (!ids.has(value)) {
      ids.set(value, resources.length);
      resources.push(value);
    }
    return "r[" + ids.get(value) + "]";
  }
  let bridge;
  try {
    wrap(GPUAdapter.prototype, "requestDevice", async function (fn, args) {
      device = await fn.apply(this, args);
      return device;
    });
    wrap(GPUCommandEncoder.prototype, "beginRenderPass", function (fn, args) {
      const p = fn.apply(this, args);
      if (args[0].label === "Direct3D shader draws") {
        if (targetPass) throw Error("more than one programmable render pass");
        targetPass = p;
        passDescriptor = args[0];
      }
      return p;
    });
    for (const name of [
      "setPipeline",
      "setBindGroup",
      "setVertexBuffer",
      "setIndexBuffer",
      "setViewport",
      "setScissorRect",
      "setStencilReference",
      "setBlendConstant",
      "draw",
      "drawIndexed",
    ]) {
      wrap(GPURenderPassEncoder.prototype, name, function (fn, args) {
        if (this === targetPass) {
          let captured = args;
          if (name === "setBindGroup" && args.length > 2) {
            const start = args.length === 5 ? args[3] : 0;
            const end = start + (args.length === 5 ? args[4] : args[2].length);
            captured = args.slice(0, 2);
            if (end > start) {
              const values = Uint32Array.from(args[2].subarray
                ? args[2].subarray(start, end) : args[2].slice(start, end));
              const key = values.join(",");
              if (!offsets.has(key)) offsets.set(key, values);
              captured.push(offsets.get(key));
            }
          }
          pending.push("p." + name + "(" + captured.map(arg).join(",") + ");");
          if (name === "draw" || name === "drawIndexed") {
            byDraw.push(pending.join(""));
            pending = [];
          }
        }
        return fn.apply(this, args);
      });
    }
    bridge = await setup_programmed(mode);
    bridge.frame(0);
    bridge.submit();
    await bridge.wait();
    await bridge.verify();
  } finally {
    for (const off of hooks.reverse()) off();
  }
  const expected = [10000, 10000, 4096, 1000][mode];
  if (
    byDraw.length !== expected ||
    pending.length ||
    passDescriptor.colorAttachments.length !== 1 ||
    passDescriptor.depthStencilAttachment
  )
    throw Error("unexpected draw shape " + [byDraw.length, expected]);
  // Keep the first four calls' initial state, then emit the verified four-draw pattern.
  for (let i = 8; i < byDraw.length; i++)
    if (byDraw[i] !== byDraw[4 + (i % 4)])
      throw Error("nonrepeating commands at " + i);
  const cycle = byDraw.slice(4, 8).join("");
  const emit = new Function(
    "r",
    "p",
    byDraw.slice(0, 4).join("") +
      "for(let i=4;i<" +
      expected +
      ";i+=4){" +
      cycle +
      "}",
  );
  const tex = device.createTexture({
    size: [8, 8],
    format: "bgra8unorm",
    usage: GPUTextureUsage.RENDER_ATTACHMENT | GPUTextureUsage.COPY_SRC,
  });
  const desc = {
    ...passDescriptor,
    colorAttachments: [
      { ...passDescriptor.colorAttachments[0], view: tex.createView() },
    ],
  };
  let encoder;
  const raw = {
    frame() {
      encoder = device.createCommandEncoder();
      const p = encoder.beginRenderPass(desc);
      emit(resources, p);
      p.end();
    },
    submit() {
      device.queue.submit([encoder.finish()]);
    },
    wait() {
      return device.queue.onSubmittedWorkDone();
    },
    async verify() {
      const read = device.createBuffer({
        size: 256 * 8,
        usage: GPUBufferUsage.COPY_DST | GPUBufferUsage.MAP_READ,
      });
      const e = device.createCommandEncoder();
      e.copyTextureToBuffer(
        { texture: tex },
        { buffer: read, bytesPerRow: 256 },
        [8, 8],
      );
      device.queue.submit([e.finish()]);
      await read.mapAsync(GPUMapMode.READ);
      const b = new Uint8Array(read.getMappedRange());
      for (let y = 0; y < 8; y++)
        for (let x = 0; x < 8; x++) {
          const i = y * 256 + 4 * x;
          if (
            b[i] !== 128 ||
            b[i + 1] !== 80 ||
            b[i + 2] !== 30 ||
            b[i + 3] !== 255
          )
            throw Error(
              "raw same-pipeline pixel " + [x, y, ...b.slice(i, i + 4)],
            );
        }
      read.unmap();
      read.destroy();
    },
    free() {
      tex.destroy();
    },
  };
  raw.frame();
  raw.submit();
  await raw.wait();
  await raw.verify();
  return {
    bridge,
    raw,
    features: [...device.features],
    limits: {
      maxBufferSize: device.limits.maxBufferSize,
      maxBindGroups: device.limits.maxBindGroups,
      minUniformBufferOffsetAlignment: device.limits.minUniformBufferOffsetAlignment,
    },
    trace: {
      first: byDraw.slice(0, 4),
      cycle: byDraw.slice(4, 8),
      width: 8,
      height: 8,
    },
  };
}

try {
  await init();
  const ad = await navigator.gpu.requestAdapter(),
    timer = ad.features.has("timestamp-query") ? gpuTimers() : null;
  const q = new URLSearchParams(location.search),
    warm = +q.get("warm"),
    samples = +q.get("samples");
  const scenarios = [],
    names = [
      "d3d8-mixed-10000",
      "d3d9-one-10000",
      "d3d9-two-4096",
      "d3d9-instanced-1000",
    ];
  let features, limits;
  for (let mode = 0; mode < names.length; mode++) {
    const captured = await capture(mode);
    ({ features, limits } = captured);
    const { bridge, raw, trace } = captured,
      paths = [raw, bridge],
      params = {
        paths,
        warm,
        samples,
        frame: (p, i) => p.frame(i),
        submit: (p) => p.submit(),
        counterNames: [
          "submissions",
          "passes",
          "draws",
          "geometryUploadBytes",
          "geometryMirrorBytes",
          "surfaceUploadBytes",
        ],
      };
    const { rows, stats } = await pairedFrames(params),
      gpu = timer
        ? await pairedGpu(params, timer)
        : [[], []];
    await raw.verify();
    await bridge.verify();
    scenarios.push({
      name: names[mode],
      stats,
      trace,
      baseline: rows[0],
      ringdx: rows[1],
      gpu,
      pixels: 64,
    });
    raw.free();
    bridge.free();
  }
  await fetch("/result", {
    method: "POST",
    body: JSON.stringify({
      data: {
        browser: navigator.userAgent, features, limits, warm, samples,
        adapter: { vendor: ad.info.vendor, architecture: ad.info.architecture },
        timingFields: [
          "frameCallMs",
          "submitCallMs",
          "queueCompletionMs",
          "frameThroughQueueCompletionMs",
          "cpuThroughSubmitMs",
        ],
        scenarios,
      },
    }),
  });
} catch (e) {
  await fetch("/result", {
    method: "POST",
    body: JSON.stringify({ error: String(e), stack: e.stack }),
  });
}
