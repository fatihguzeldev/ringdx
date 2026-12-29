import { pairedFrames, pairedGpu } from "./paired.mjs";
import init, { setup_execute } from "./generated/browser_fixture.js";
import { gpuTimers } from "./gpu-time.mjs";

const width = 400,
  verticesPerBuffer = 300,
  buffers = 100;
async function reference(adapter) {
  const device = await adapter.requestDevice({
    requiredFeatures: adapter.features.has("timestamp-query")
      ? ["timestamp-query"]
      : [],
  });
  const errors = [];
  device.addEventListener("uncapturederror", (e) =>
    errors.push(String(e.error.message)),
  );
  const mesh = new ArrayBuffer(verticesPerBuffer * buffers * 12);
  const data = new DataView(mesh);
  for (let y = 0, at = 0; y < 100; ++y)
    for (let x = 0; x < 100; ++x) {
      for (const [dx, dy] of [
        [0, 0],
        [3, 0],
        [0, 3],
      ]) {
        data.setFloat32(at, x * 4 + dx, true);
        data.setFloat32(at + 4, y * 4 + dy, true);
        data.setUint32(at + 8, 0xff204060, true);
        at += 12;
      }
    }
  const gpu = device.createBuffer({
    size: mesh.byteLength,
    usage: GPUBufferUsage.COPY_DST | GPUBufferUsage.VERTEX,
  });
  device.queue.writeBuffer(gpu, 0, mesh);
  const texture = device.createTexture({
    size: [width, width],
    format: "bgra8unorm",
    usage: GPUTextureUsage.RENDER_ATTACHMENT | GPUTextureUsage.COPY_SRC,
  });
  const code = device.createShaderModule({
    code: `
    struct V { @builtin(position) p:vec4f, @location(0) c:vec4f };
    @vertex fn vs(@location(0) xy:vec2f, @location(1) color:vec4f)->V {
      return V(vec4f((xy.x+0.5)/200.-1., 1.-(xy.y+0.5)/200.,0.5,1.),color.bgra);
    }
    @fragment fn fs(v:V)->@location(0) vec4f { return v.c; }`,
  });
  const pipeline = device.createRenderPipeline({
    layout: "auto",
    vertex: {
      module: code,
      entryPoint: "vs",
      buffers: [
        {
          arrayStride: 12,
          attributes: [
            { shaderLocation: 0, offset: 0, format: "float32x2" },
            { shaderLocation: 1, offset: 8, format: "unorm8x4" },
          ],
        },
      ],
    },
    fragment: {
      module: code,
      entryPoint: "fs",
      targets: [{ format: "bgra8unorm" }],
    },
  });
  let encoder;
  return {
    errors,
    frame(dirty, alternate) {
      if (dirty) {
        for (let at = 8; at < mesh.byteLength; at += 12)
          data.setUint32(at, alternate ? 0xffc08040 : 0xff204060, true);
        device.queue.writeBuffer(gpu, 0, mesh);
      }
      encoder = device.createCommandEncoder();
      const pass = encoder.beginRenderPass({
        colorAttachments: [
          {
            view: texture.createView(),
            loadOp: "clear",
            clearValue: [0, 0, 0, 1],
            storeOp: "store",
          },
        ],
      });
      pass.setPipeline(pipeline);
      pass.setVertexBuffer(0, gpu);
      for (let i = 0; i < buffers; i++)
        pass.draw(verticesPerBuffer, 1, i * verticesPerBuffer);
      pass.end();
    },
    submit() {
      device.queue.submit([encoder.finish()]);
    },
    wait() {
      return device.queue.onSubmittedWorkDone();
    },
    async pixels() {
      const pitch = Math.ceil((width * 4) / 256) * 256;
      const read = device.createBuffer({
        size: pitch * width,
        usage: GPUBufferUsage.COPY_DST | GPUBufferUsage.MAP_READ,
      });
      const copy = device.createCommandEncoder();
      copy.copyTextureToBuffer(
        { texture },
        { buffer: read, bytesPerRow: pitch },
        [width, width],
      );
      device.queue.submit([copy.finish()]);
      await read.mapAsync(GPUMapMode.READ);
      const src = new Uint8Array(read.getMappedRange()),
        out = new Uint8Array(width * width * 4);
      for (let y = 0; y < width; y++)
        out.set(src.subarray(y * pitch, y * pitch + width * 4), y * width * 4);
      read.unmap();
      read.destroy();
      return out;
    },
  };
}

async function run() {
  await init();
  const adapter = await navigator.gpu.requestAdapter();
  const timedGpu = gpuTimers();
  const candidate = await setup_execute(),
    raw = await reference(adapter),
    paths = [raw, candidate];
  const params = new URLSearchParams(location.search);
  const warm = Number(params.get("warm")),
    samples = Number(params.get("samples"));
  const scenarios = [];
  for (const dirty of [false, true]) {
    let hash;
    for (const alternate of dirty ? [false, true] : [false]) {
      for (const p of paths) {
        p.frame(dirty, alternate);
        p.submit();
        await p.wait();
      }
      const [a, b] = await Promise.all(paths.map((p) => p.pixels()));
      const mismatch = a.findIndex((v, i) => v !== b[i]);
      if (mismatch !== -1)
        throw Error(
          "execute reference mismatch at byte " +
            mismatch +
            " expected " +
            a[mismatch] +
            " actual " +
            b[mismatch],
        );
      const expected = alternate ? [64, 128, 192, 255] : [96, 64, 32, 255];
      for (let y = 0; y < 100; y++)
        for (let x = 0; x < 100; x++) {
          for (const [offset, color] of [
            [1, expected],
            [3, [0, 0, 0, 255]],
          ]) {
            let at = ((4 * y + offset) * width + 4 * x + offset) * 4;
            if (color.some((v, i) => a[at + i] !== v))
              throw Error("execute pixel " + x + "," + y);
          }
        }
      hash = Array.from(
        new Uint8Array(await crypto.subtle.digest("SHA-256", a)),
        (n) => n.toString(16).padStart(2, "0"),
      ).join("");
    }
    const names = [
      "triangles",
      "drawCalls",
      "renderPasses",
      "submissions",
      "geometryUploadBytes",
      "readbacks",
      "decodeHits",
      "decodes",
    ];
    const pair = {
      paths,
      warm,
      samples,
      frame: (p, i) => p.frame(dirty, !!(i % 2)),
      submit: (p) => p.submit(),
      counterNames: names,
    };
    const { rows, stats } = await pairedFrames(pair);
    if (
      stats.triangles !== 10000 * samples ||
      stats.drawCalls !== 100 * samples ||
      stats.renderPasses !== samples ||
      stats.readbacks !== 0 ||
      stats[dirty ? "decodes" : "decodeHits"] !== samples * 100 ||
      stats[dirty ? "decodeHits" : "decodes"] !== 0
    )
      throw Error("execute counters " + JSON.stringify(stats));
    const gpu = await pairedGpu(
      pair,
      adapter.features.has("timestamp-query") ? timedGpu : null,
    );
    scenarios.push({
      name: dirty ? "d3d1-dirty-execute" : "d3d1-unchanged-execute",
      hash,
      stats,
      baseline: rows[0],
      ringdx: rows[1],
      gpu,
    });
  }
  // Draw and move a keyed sprite before flushing. Source and destination
  // alias, so read from an immutable reference even where writes overlap.
  for (const p of paths) p.frame(true, false);
  candidate.overlap_keyed_sprite();
  for (const p of paths) p.submit();
  await Promise.all(paths.map((p) => p.wait()));
  const [source, actual] = await Promise.all(paths.map((p) => p.pixels()));
  const expected = source.slice();
  let changed = 0, preserved = 0;
  for (let i = 4; i < source.length; i += 4) {
    if (i % (4 * width) === 0) continue;
    const transparent = source[i - 4] === 0 && source[i - 3] === 0 && source[i - 2] === 0;
    if (transparent) {
      if (source[i] !== 0) preserved++;
    } else {
      if (source[i] === 0) changed++;
      expected.set(source.subarray(i - 4, i), i);
    }
  }
  if (!changed || !preserved || actual.length !== expected.length ||
      expected.some((v, i) => actual[i] !== v))
    throw Error("keyed self blit on the Execute target");
  if (raw.errors.length) throw Error(raw.errors.join("\n"));
  const { vendor, architecture, device, description } = adapter.info;
  return {
    browser: navigator.userAgent,
    adapter: { vendor, architecture, device, description },
    features: [...adapter.features],
    keyedOverlap: { changed, preserved },
    warm,
    samples,
    timingFields: [
      "frameCallMs",
      "submitCallMs",
      "queueCompletionMs",
      "frameThroughQueueCompletionMs",
      "cpuThroughSubmitMs",
    ],
    scenarios,
  };
}
try {
  const data = await run();
  await fetch("result", { method: "POST", body: JSON.stringify({ data }) });
} catch (error) {
  await fetch("result", {
    method: "POST",
    body: JSON.stringify({ error: String(error), stack: error.stack }),
  });
}
