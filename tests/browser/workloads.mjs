import { pairedFrames, pairedGpu } from "./paired.mjs";
import init, { setup_volume } from "./generated/browser_fixture.js";
import { gpuTimers } from "./gpu-time.mjs";

const triangles = 5000,
  width = 400,
  height = 200;
const cases = [
  ["d3d2-tl-1", 0, 1],
  ["d3d2-tl-100", 0, 100],
  ["d3d2-tl-5000", 0, 5000],
  ["d3d3-vb-100", 1, 100],
  ["d3d7-vb-100", 2, 100],
  ["d3d3-indexed-strided", 3, 1],
  ["d3d7-indexed-strided", 4, 1],
  ["d3d7-vb-state-blocks-100", 5, 100],
];

const heavyCases = [
  ["d3d3-static-vb-10000", 6, 10000],
  ["d3d3-indexed-strided-10000", 7, 10000],
  ["d3d3-alternating-stages-2000", 8, 2000],
  ["d3d7-changing-world-4000", 9, 4000],
  ["d3d7-state-blocks-4000", 10, 4000],
  ["d3d2-tl-light-1", 11, 1],
  ["d3d2-tl-light-100", 11, 100],
  ["d3d2-tl-light-5000", 11, 5000],
];

// All cases issue the same 10,000 indexed draws, with each guest triangle drawn twice.
const mutationCases = [
  ["unchanged", 1, 0],
  ["scattered-1pct", 100, triangles],
  ["scattered-10pct", 10, triangles],
  ["clustered-10pct", 1, triangles / 10],
  ["dense", 1, triangles],
].map(([pattern, step, end]) => [
  "d3d3-indexed-strided-" + pattern, 7, 10000, { step, end },
]);

// Observe a separate frame so JS instrumentation never enters the CPU samples.
function transferCounts(render) {
  const counts = { writes: 0, uploadBytes: 0, copies: 0, dispatches: 0, submissions: 0 };
  const write = GPUQueue.prototype.writeBuffer;
  const copy = GPUCommandEncoder.prototype.copyBufferToBuffer;
  const dispatch = GPUComputePassEncoder.prototype.dispatchWorkgroups;
  const submit = GPUQueue.prototype.submit;
  GPUQueue.prototype.writeBuffer = function (buffer, offset, data, start = 0, length) {
    const elementBytes = data.BYTES_PER_ELEMENT || 1;
    counts.writes++;
    counts.uploadBytes += length === undefined
      ? data.byteLength - start * elementBytes
      : length * elementBytes;
    return write.apply(this, arguments);
  };
  GPUCommandEncoder.prototype.copyBufferToBuffer = function (...args) {
    counts.copies++;
    return copy.apply(this, args);
  };
  GPUComputePassEncoder.prototype.dispatchWorkgroups = function (...args) {
    counts.dispatches++;
    return dispatch.apply(this, args);
  };
  GPUQueue.prototype.submit = function (...args) {
    counts.submissions++;
    return submit.apply(this, args);
  };
  try {
    render();
  } finally {
    GPUQueue.prototype.writeBuffer = write;
    GPUCommandEncoder.prototype.copyBufferToBuffer = copy;
    GPUComputePassEncoder.prototype.dispatchWorkgroups = dispatch;
    GPUQueue.prototype.submit = submit;
  }
  return counts;
}

function singleTriangle(mode) {
  return mode >= 6 && mode <= 10;
}

function color(i) {
  return [(i * 17 + 1) & 255, (i * 31 + 2) & 255, (i * 47 + 3) & 255];
}

async function reference(adapter) {
  const device = await adapter.requestDevice();
  const errors = [];
  device.addEventListener("uncapturederror", (event) =>
    errors.push(event.error.message),
  );
  const { queue } = device;
  const code = await (await fetch("fixed.wgsl")).text();
  const module = device.createShaderModule({
    code:
      code +
      `
    @group(3) @binding(1) var<storage,read> worlds: array<mat4x4f>;
    @vertex fn vs_world(@location(0) pos: vec4f, @location(1) diffuse: vec4f,
        @builtin(instance_index) i: u32) -> Vertex {
      let p=worlds[i]*pos;
      let clip=vec4f(p.xy+vec2f(1./400.,-1./200.)*p.w,p.zw);
      return Vertex(clip,diffuse,vec2f(0.),vec2f(0.),vec4f(0.,0.,0.,1.),vec2f(0.));
    }
  `,
  });
  const bindLayout = device.createBindGroupLayout({
    entries: [
      { binding: 0, visibility: GPUShaderStage.FRAGMENT, texture: {} },
      { binding: 2, visibility: GPUShaderStage.FRAGMENT, texture: {} },
      { binding: 1, visibility: GPUShaderStage.FRAGMENT, sampler: {} },
    ],
  });
  const colorLayout = device.createBindGroupLayout({
    entries: [
      {
        binding: 0,
        visibility: GPUShaderStage.FRAGMENT,
        buffer: { type: "uniform" },
      },
    ],
  });
  const worldLayout = device.createBindGroupLayout({
    entries: [
      {
        binding: 1,
        visibility: GPUShaderStage.VERTEX,
        buffer: { type: "read-only-storage" },
      },
    ],
  });
  const worldPipelineLayout = device.createPipelineLayout({
    bindGroupLayouts: [bindLayout, bindLayout, colorLayout, worldLayout],
  });
  const layout = device.createPipelineLayout({
    bindGroupLayouts: [bindLayout, bindLayout, colorLayout],
  });
  const buffer = (data, usage) => {
    const buf = device.createBuffer({
      size: data.byteLength,
      usage: usage | GPUBufferUsage.COPY_DST,
    });
    queue.writeBuffer(buf, 0, data);
    return buf;
  };
  const constants = device.createBindGroup({
    layout: colorLayout,
    entries: [
      {
        binding: 0,
        resource: {
          buffer: buffer(
            new Float32Array([1, 1, 1, 1, ...Array(20).fill(0)]),
            GPUBufferUsage.UNIFORM,
          ),
        },
      },
    ],
  });
  const white = device.createTexture({
    size: [1, 1],
    format: "bgra8unorm",
    usage: GPUTextureUsage.TEXTURE_BINDING | GPUTextureUsage.COPY_DST,
  });
  queue.writeTexture(
    { texture: white },
    new Uint8Array([255, 255, 255, 255]),
    { bytesPerRow: 4 },
    [1, 1],
  );
  const group = device.createBindGroup({
    layout: bindLayout,
    entries: [
      { binding: 0, resource: white.createView() },
      { binding: 2, resource: white.createView() },
      { binding: 1, resource: device.createSampler() },
    ],
  });
  const makePipeline = (blend, shaderConstants = {}, world = false) =>
    device.createRenderPipeline({
      layout: world ? worldPipelineLayout : layout,
      vertex: {
        module,
        entryPoint: world ? "vs_world" : "vs",
        buffers: [
          {
            arrayStride: 64,
            attributes: [
              { shaderLocation: 0, offset: 0, format: "float32x4" },
              { shaderLocation: 1, offset: 16, format: "float32x4" },
              { shaderLocation: 2, offset: 32, format: "float32x2" },
              { shaderLocation: 3, offset: 40, format: "float32x2" },
              { shaderLocation: 4, offset: 48, format: "float32x4" },
            ],
          },
        ],
      },
      fragment: {
        module,
        entryPoint: "fs",
        constants: shaderConstants,
        targets: [{ format: "bgra8unorm", blend }],
      },
      primitive: { topology: "triangle-list" },
    });
  const keepDest = { srcFactor: "zero", dstFactor: "one" };
  const pipelines = [
    makePipeline(),
    makePipeline({ color: keepDest, alpha: keepDest }),
    makePipeline(undefined, { stage0_rgb: 2, stage0_a: 2 }),
    makePipeline(undefined, { stage0_rgb: 2 | (16 << 8), stage0_a: 2 }),
    makePipeline(undefined, {}, true),
  ];
  const vertices = new Float32Array(triangles * 3 * 16);
  const cyclic = new Uint32Array(triangles * 3);
  for (let i = 0; i < triangles; i++) {
    const x = (i % 100) * 4,
      y = Math.floor(i / 100) * 4,
      rgb = color(i).map((n) => n / 255);
    [
      [x, y],
      [x + 3, y],
      [x, y + 3],
    ].forEach(([sx, sy], j) => {
      vertices.set(
        [
          (2 * sx + 1) / width - 1,
          1 - (2 * sy + 1) / height,
          0.5,
          1,
          ...rgb,
          1,
          0,
          0,
          0,
          0,
          0,
          0,
          0,
          1,
        ],
        (3 * i + j) * 16,
      );
      cyclic[3 * i + j] = 3 * i + ((j + 1) % 3);
    });
  }
  const vertex = buffer(vertices, GPUBufferUsage.VERTEX);
  const objectVertices = new Float32Array(3 * 16);
  for (const [i, [x, y]] of [
    [0, 0],
    [6 / width, 0],
    [0, -6 / height],
  ].entries()) {
    objectVertices.set(
      [x, y, 0.5, 1, 222 / 255, 118 / 255, 53 / 255, 1],
      16 * i,
    );
  }
  const objectBuffer = buffer(objectVertices, GPUBufferUsage.VERTEX);
  const worlds = new Float32Array(4000 * 16);
  for (let i = 0; i < 4000; i++) {
    for (const k of [0, 5, 10, 15]) worlds[16 * i + k] = 1;
  }
  const worldBuffer = buffer(worlds, GPUBufferUsage.STORAGE);
  const worldGroup = device.createBindGroup({
    layout: worldLayout,
    entries: [{ binding: 1, resource: { buffer: worldBuffer } }],
  });
  const indices = buffer(cyclic, GPUBufferUsage.INDEX);
  const image = device.createTexture({
    size: [width, height],
    format: "bgra8unorm",
    usage: GPUTextureUsage.RENDER_ATTACHMENT | GPUTextureUsage.COPY_SRC,
  });
  const view = image.createView();
  let encoder, dirtyFloats = 0;
  return {
    errors,
    features: [...device.features],
    limits: {
      maxTextureDimension2D: device.limits.maxTextureDimension2D,
      maxBufferSize: device.limits.maxBufferSize,
    },
    set_strided_colors(step, end, inverted) {
      for (let i = 0; i < end; i += step) {
        const rgb = color(i).map((c) => (inverted ? 255 - c : c) / 255);
        for (let j = 0; j < 3; j++) vertices.set(rgb, (i * 3 + j) * 16 + 4);
      }
      // The reference uploads one contiguous range spanning the edited vertices.
      if (end) {
        const last = Math.floor((end - 1) / step) * step;
        dirtyFloats = Math.max(dirtyFloats, (last + 1) * 3 * 16);
      }
    },
    set_first_strided_color(argb) {
      const rgba = new Float32Array([16, 8, 0, 24].map((shift) => ((argb >>> shift) & 255) / 255));
      for (let i = 0; i < 3; i++) queue.writeBuffer(vertex, i * 64 + 16, rgba);
    },
    frame(mode, calls) {
      if (dirtyFloats) {
        queue.writeBuffer(vertex, 0, vertices, 0, dirtyFloats);
        dirtyFloats = 0;
      }
      encoder = device.createCommandEncoder();
      const pass = encoder.beginRenderPass({
        colorAttachments: [
          { view, loadOp: "clear", storeOp: "store", clearValue: [0, 0, 0, 1] },
        ],
      });
      if (mode === 9) {
        for (let i = 0; i < calls; i++) {
          worlds[16 * i + 12] = -1 + (4 * (i % 100) + 0.25) / 200;
          worlds[16 * i + 13] = 1 - (4 * Math.floor(i / 100) + 0.25) / 100;
        }
        queue.writeBuffer(worldBuffer, 0, worlds);
      }
      pass.setPipeline(pipelines[mode === 9 ? 4 : mode === 8 ? 2 : 0]);
      pass.setBindGroup(0, group);
      pass.setBindGroup(1, group);
      pass.setBindGroup(2, constants);
      if (mode === 9) pass.setBindGroup(3, worldGroup);
      pass.setVertexBuffer(0, mode === 9 ? objectBuffer : vertex);
      const indexed = mode === 3 || mode === 4 || mode === 7;
      if (indexed) pass.setIndexBuffer(indices, "uint32");
      const count = singleTriangle(mode) ? 3 : cyclic.length / calls;
      for (let i = 0; i < calls; i++) {
        if ((mode === 5 || mode === 10) && i)
          pass.setPipeline(pipelines[i % 2]);
        if (mode === 8 && i) pass.setPipeline(pipelines[2 + (i % 2)]);
        if (mode === 9) pass.draw(3, 1, 0, i);
        else if (indexed)
          pass.drawIndexed(count, 1, (i * count) % cyclic.length);
        else pass.draw(count, 1, (i * count) % cyclic.length);
      }
      pass.end();
    },
    submit() {
      queue.submit([encoder.finish()]);
    },
    wait() {
      return queue.onSubmittedWorkDone();
    },
    async pixels() {
      const pitch = Math.ceil((width * 4) / 256) * 256;
      const dst = device.createBuffer({
        size: pitch * height,
        usage: GPUBufferUsage.COPY_DST | GPUBufferUsage.MAP_READ,
      });
      const enc = device.createCommandEncoder();
      enc.copyTextureToBuffer(
        { texture: image },
        { buffer: dst, bytesPerRow: pitch },
        [width, height],
      );
      queue.submit([enc.finish()]);
      await dst.mapAsync(GPUMapMode.READ);
      const mapped = new Uint8Array(dst.getMappedRange()),
        tight = new Uint8Array(width * height * 4);
      for (let y = 0; y < height; y++)
        tight.set(
          mapped.subarray(y * pitch, y * pitch + width * 4),
          y * width * 4,
        );
      dst.unmap();
      dst.destroy();
      return tight;
    },
  };
}

async function witness(candidate, baseline, mode, calls, { firstColor, inverted, counts } = {}) {
  for (const p of [candidate, baseline]) {
    const draw = () => {
      p.frame(mode, calls);
      p.submit();
    };
    if (counts) counts[p === candidate ? "ringdx" : "reference"] = transferCounts(draw);
    else draw();
    await p.wait();
  }
  const [a, b] = await Promise.all([candidate.pixels(), baseline.pixels()]);
  const diff = a.findIndex((v, i) => v !== b[i]);
  if (diff !== -1)
    throw Error(
      "different GPU output at byte " + diff + " " + a[diff] + " vs " + b[diff],
    );
  for (let i = 0; i < triangles; i++) {
    const x = 4 * (i % 100),
      y = 4 * Math.floor(i / 100);
    const drawn = !singleTriangle(mode) || i < calls;
    const skipped =
      (mode === 10 && i % 2 === 1) ||
      (mode === 5 && Math.floor(i / (triangles / calls)) % 2 === 1);
    let rgb = mode === 9 ? [222, 118, 53] : color(i);
    if (i === 0 && firstColor) rgb = firstColor;
    if (inverted && i < inverted.end && i % inverted.step === 0)
      rgb = rgb.map((n) => 255 - n);
    if (mode === 8 && i % 2 === 1) rgb = rgb.map((n) => 255 - n);
    const [r, g, blue] = drawn && !skipped ? rgb : [0, 0, 0];
    for (const [offset, expected] of [
      [1, [blue, g, r, 255]],
      [3, [0, 0, 0, 255]],
    ]) {
      const p = ((y + offset) * width + x + offset) * 4;
      if (expected.some((v, c) => a[p + c] !== v))
        throw Error("triangle " + i + " witness " + offset);
    }
  }
  return [...new Uint8Array(await crypto.subtle.digest("SHA-256", a))]
    .map((n) => n.toString(16).padStart(2, "0"))
    .join("");
}

async function run() {
  await init();
  const adapter = await navigator.gpu?.requestAdapter();
  if (!adapter) throw Error("no WebGPU adapter");
  const timedGpu = gpuTimers(),
    candidate = await setup_volume(),
    baseline = await reference(adapter);
  const params = new URLSearchParams(location.search),
    warm = Number(params.get("warm")),
    samples = Number(params.get("samples"));
  const paths = [baseline, candidate],
    scenarios = [];
  const timingFields = [
    "frameCallMs",
    "submitCallMs",
    "queueCompletionMs",
    "frameThroughQueueCompletionMs",
    "cpuThroughSubmitMs",
  ];
  const counterKeys = [
    "triangles",
    "drawCalls",
    "drawRenderPasses",
    "drawBatchSubmissions",
    "geometryUploadBytes",
    "readbacks",
    "geometryPackedBytes",
    "staticDrawCalls",
    "geometryPatchBytesStaged",
    "geometryBytesReused",
  ];
  await candidate.verify_static_order();
  await candidate.verify_fog_and_stage_switches();
  const profiles = { heavy: heavyCases, mutation: mutationCases };
  const tests = profiles[params.get("profile")] || cases;
  for (const [name, mode, calls, edit] of tests) {
    const frameTriangles = singleTriangle(mode) ? calls : triangles;
    const hash = await witness(candidate, baseline, mode, calls);
    let sparseEdit, mutation, expectedUploadBytes;
    if (edit) {
      const first = {}, restored = {}, repeated = {};
      const changedDraws = 2 * Math.ceil(edit.end / edit.step);
      // A recurring pattern can use a different upload strategy from the first edit.
      for (const [inverted, counts] of [[true, first], [false, restored], [true, repeated]]) {
        for (const p of paths) p.set_strided_colors(edit.step, edit.end, inverted);
        const before = candidate.stats();
        const edited = await witness(candidate, baseline, mode, calls, {
          inverted: inverted && edit, counts,
        });
        if ((edited !== hash) !== (inverted && edit.end > 0))
          throw Error("unexpected mutation witness " + name);
        const after = candidate.stats();
        counts.ringdx.mirrorBytes = Number(after[6] - before[6]);
        counts.ringdx.stagedBytes = Number(after[8] - before[8]);
        const { submissions, uploadBytes, writes } = counts.ringdx;
        // Allow room for metadata on the first edit and on recurring edits.
        const bytesPerDraw = counts === first ? 256 : 96;
        if (submissions !== 1 || (name === "d3d3-indexed-strided-scattered-10pct" &&
            (uploadBytes > changedDraws * bytesPerDraw || writes > 4)))
          throw Error(name + " exceeded sparse transfer budget: " + JSON.stringify(counts.ringdx));
      }
      // Even frame indices restore guest colors. Count each direction inside the sample window.
      const restores = Math.floor((samples + 1 - (warm % 2)) / 2);
      expectedUploadBytes = restores * restored.ringdx.uploadBytes +
        (samples - restores) * repeated.ringdx.uploadBytes;
      mutation = {
        changedDraws, firstTransfers: first.ringdx, restoredTransfers: restored.ringdx,
        transfers: repeated.ringdx, referenceTransfers: repeated.reference,
      };
    } else if (mode === 7) {
      // The same guest triangle is submitted at two widely separated offsets.
      for (const p of paths) p.set_first_strided_color(0xffabcdef);
      const before = candidate.stats();
      const edited = await witness(candidate, baseline, mode, calls, { firstColor: [0xab, 0xcd, 0xef] });
      const after = candidate.stats();
      const uploaded = after[4] - before[4];
      sparseEdit = { uploadBytes: Number(uploaded), packedBytes: Number(after[6] - before[6]) };
      if (edited === hash || uploaded <= 0n || uploaded > 512n)
        throw Error("sparse strided edit transferred " + uploaded + " bytes");
      for (const p of paths) p.set_first_strided_color(0xff010203);
      if (await witness(candidate, baseline, mode, calls) !== hash)
        throw Error("restored strided input did not restore the image");
    }
    const computeGpu = edit && [[], []];
    const pair = {
      computeGpu,
      paths,
      warm,
      samples,
      prepare: edit && ((p, i) => p.set_strided_colors(edit.step, edit.end, Boolean(i % 2))),
      frame: (p) => p.frame(mode, calls),
      submit: (p) => p.submit(),
      counterNames: counterKeys,
    };
    const { rows, stats } = await pairedFrames(pair);
    stats.pipelineCacheDelta = stats.cachedPipelinesAfter - stats.cachedPipelinesBefore;
    if (stats.pipelineCacheDelta !== 0) throw Error(name + " rebuilt a warm pipeline");
    // Each single-triangle draw streams three 18-float vertices and three u32 indices.
    const reuseBytes = (calls - (mutation?.changedDraws ?? 0)) * samples * 3 * (72 + 4);
    if (
      stats.triangles !== frameTriangles * samples ||
      stats.drawCalls !== calls * samples ||
      stats.drawRenderPasses !== samples ||
      stats.drawBatchSubmissions !== samples ||
      stats.readbacks !== 0 ||
      (mode === 7 && stats.geometryBytesReused !== reuseBytes) ||
      (edit && stats.geometryUploadBytes !== expectedUploadBytes) ||
      (!edit?.end && warm > 0 && [3, 4, 7].includes(mode) &&
        (stats.geometryPackedBytes !== 0 || stats.geometryUploadBytes !== 0)) ||
      ([1, 2, 5, 6, 8, 10].includes(mode) &&
        (stats.staticDrawCalls !== calls * samples ||
          stats.geometryPackedBytes !== 0 ||
          stats.geometryUploadBytes !== 0))
    )
      throw Error(name + " " + JSON.stringify(stats));
    const gpu = await pairedGpu(
      pair,
      adapter.features.has("timestamp-query") ? timedGpu : null,
    );
    scenarios.push({
      name,
      ...(sparseEdit && { sparseEdit }),
      ...(edit && { ...mutation, computeGpu }),
      present: false,
      triangles: frameTriangles,
      calls,
      hash,
      stats,
      baseline: rows[0],
      ringdx: rows[1],
      gpu,
    });
    if (edit) {
      for (const p of paths) p.set_strided_colors(edit.step, edit.end, false);
    }
  }
  const retained = [];
  if (params.get("profile") === "heavy") {
    const fields = ["series", "cpuMs", "throughQueueDoneMs", "visited", "transformed",
      "packets", "triangles", "preparedBytes", "reused", "geometryUploadBytes",
      "textureUploadBytes", "draws", "patchStagedBytes"];
    for (const size of [1000, 10000, 50000, 100000]) {
      const raw = await candidate.retained_metrics(size, () => performance.now());
      const rows = [];
      for (let i = 0; i < raw.length; i += fields.length)
        rows.push(Array.from(raw.subarray(i, i + fields.length)));
      if (size === 50000) {
        const updates = rows.filter((r) => r[0] === 2);
        if (updates.length !== 1000 ||
            updates.some((row, i) => row[6] !== 50000 - (i % 2) || row[9] > 128 * 1024))
          throw Error("progressive mesh did not limit uploads to changed blocks");
      }
      retained.push({ size, fields, rows });
    }
  }
  if (baseline.errors.length) throw Error(baseline.errors.join("\n"));
  const { vendor, architecture, device, description } = adapter.info;
  return {
    browser: navigator.userAgent,
    adapter: { vendor, architecture, device, description },
    features: baseline.features,
    limits: baseline.limits,
    width,
    height,
    warm,
    samples,
    timingFields,
    gpuTiming: "sumOfRenderPassDurationsMs",
    retained,
    scenarios,
  };
}
try {
  const data = await run();
  await fetch("result", { method: "POST", body: JSON.stringify({ data }) });
} catch (error) {
  await fetch("result", {
    method: "POST",
    body: JSON.stringify({ error: String(error), stack: error?.stack }),
  });
}
