export async function verifyTessellationShaders([hullShader, domainShader]) {
  const adapter = await navigator.gpu.requestAdapter();
  if (!adapter) throw Error("no WebGPU adapter for tessellation verification");
  const device = await adapter.requestDevice();
  try {
    device.pushErrorScope("validation");
    const storage = GPUBufferUsage.STORAGE | GPUBufferUsage.COPY_SRC;
    function buffer(data, usage) {
      const value = device.createBuffer({
        size: typeof data === "number" ? data : data.byteLength,
        usage,
        mappedAtCreation: typeof data !== "number",
      });
      if (typeof data !== "number") {
        new Uint8Array(value.getMappedRange()).set(new Uint8Array(data.buffer));
        value.unmap();
      }
      return value;
    }
    const input = buffer(new Float32Array([
      -1, 1, 0.5, 1, 1, 0, 0, 1,
       1, 1, 0.5, 1, 0, 1, 0, 1,
      -1,-1, 0.5, 1, 0, 0, 1, 1,
      -1, 1, 0.25, 1, 0, 1, 1, 1,
       1, 1, 0.25, 1, 1, 0, 1, 1,
      -1,-1, 0.25, 1, 1, 1, 0, 1,
    ]), storage);
    const control = buffer(2 * 3 * 2 * 16, storage);
    const patch = buffer(2 * 4 * 16, storage);
    const work = buffer(new Uint32Array([
      0x3f000000, 0x3e800000, 0x3e800000, 0,
      0x3f000000, 0x3e800000, 0x3e800000, 1,
    ]), storage);
    const output = buffer(2 * 2 * 16, storage);
    const hullSettings = buffer(new Uint32Array([2, 0, 2, 0]), GPUBufferUsage.UNIFORM);
    const domainSettings = buffer(new Uint32Array([2, 0, 2, 4]), GPUBufferUsage.UNIFORM);

    async function stage(code, entryPoint, types, buffers) {
      const module = device.createShaderModule({ code });
      const diagnostics = (await module.getCompilationInfo()).messages.filter((item) => item.type === "error");
      if (diagnostics.length)
        throw Error(diagnostics.map(({ lineNum, message }) => `${lineNum}: ${message}`).join("\n"));
      const bindGroupLayout = device.createBindGroupLayout({
        entries: types.map((type, binding) => ({ binding, visibility: GPUShaderStage.COMPUTE, buffer: { type } })),
      });
      const pipeline = await device.createComputePipelineAsync({
        layout: device.createPipelineLayout({ bindGroupLayouts: [bindGroupLayout] }),
        compute: { module, entryPoint },
      });
      const group = device.createBindGroup({
        layout: bindGroupLayout,
        entries: buffers.map((buffer, binding) => ({ binding, resource: { buffer } })),
      });
      return { pipeline, group };
    }
    const both = await Promise.all([
      stage(hullShader, "hull_main",
        ["read-only-storage", "storage", "storage", "uniform"],
        [input, control, patch, hullSettings]),
      stage(domainShader, "domain_main",
        ["read-only-storage", "read-only-storage", "read-only-storage", "storage", "uniform"],
        [control, patch, work, output, domainSettings]),
    ]);
    const readback = buffer(patch.size + output.size, GPUBufferUsage.MAP_READ | GPUBufferUsage.COPY_DST);
    const commands = device.createCommandEncoder();
    for (const { pipeline, group } of both) {
      const pass = commands.beginComputePass();
      pass.setPipeline(pipeline);
      pass.setBindGroup(0, group);
      pass.dispatchWorkgroups(1);
      pass.end();
    }
    commands.copyBufferToBuffer(patch, 0, readback, 0, patch.size);
    commands.copyBufferToBuffer(output, 0, readback, patch.size, output.size);
    device.queue.submit([commands.finish()]);
    const validation = await device.popErrorScope();
    if (validation) throw Error(validation.message);
    await readback.mapAsync(GPUMapMode.READ);
    const words = new Float32Array(readback.getMappedRange());
    const expected = [
      ...Array.from({ length: 8 }, () => [2, 0, 0, 0]).flat(),
      -0.5, 0.5, 0.5, 1, 0.5, 0.25, 0.25, 1,
      -0.5, 0.5, 0.25, 1, 0.5, 0.75, 0.75, 1,
    ];
    const index = expected.findIndex((value, index) => words[index] !== value);
    if (index !== -1) throw Error(`Hull/domain result at word ${index}: ${words[index]} expected ${expected[index]}`);
    readback.unmap();
  } finally {
    device.destroy();
  }
}

export async function verifyFixedTessellation(sources) {
  // CHWTessellator reference counts and FNV hashes of its float32 UV and uint32 index arrays.
  const cases = [
    [0, 0, 1, [2, 3], [8, 12, 0x546aff05, 0x561798b5]],
    [0, 2, 0, [3.25, 4.5], [24, 24, 0x26f1b385, 0x849d51ed]],
    [0, 3, 1, [64, 64], [4160, 8192, 0xc0cbb7c5, 0x2ae650c5]],
    [1, 0, 2, [1, 1, 1, 0, 1], [3, 3, 0xdb77879d, 0x22ae7a28]],
    [1, 0, 2, [2, 2, 2, 0, 2], [7, 18, 0x7a6a723d, 0x64159301]],
    [1, 1, 3, [6.1, 2.1, 7.3, 0, 6.4], [45, 210, 0x90c453ad, 0xeb79b816]],
    [1, 2, 2, [3.5, 7.2, 1.1, 0, 2.5], [20, 63, 0xf2fdbbe5, 0x24db2d57]],
    [1, 2, 0, [1.00000762939453125, 1, 1, 0, 1], [3, 3, 0xdb77879d, 0x22ae7a28]],
    [1, 2, 0, [1.0000077486038208, 1, 1, 0, 1], [8, 8, 0xc1e91905, 0x6bf6a41d]],
    [1, 3, 2, [2.1, 1.5, 6.2, 0, 3.2], [21, 78, 0x607e17ed, 0x9c73cfef]],
    [1, 0, 2, [NaN, 2, 2, 0, 2], [0, 0, 0x811c9dc5, 0x811c9dc5]],
    [2, 0, 2, [1, 1, 1, 1, 1, 1], [4, 6, 0x9ee17165, 0x60b85d65]],
    [2, 0, 3, [4, 6, 7, 8, 3, 6], [35, 129, 0x1c83089d, 0xa97406b0]],
    [2, 2, 2, [3.5, 7.2, 1.1, 6.5, 4.25, 2.5], [32, 114, 0x77c7d6c5, 0xd058ca03]],
    [2, 3, 2, [2.1, 3.5, 6.2, 3.1, 3.2, 5.4], [35, 144, 0xb70bec9d, 0x1b0a0f25]],
    [2, 0, 2, [2, 3, 3, 2, 5, 3], [18, 72, 0x857c9595, 0x9592468b]],
    [2, 0, 2, [2, 3, 3, 2, 3, 5], [18, 72, 0x9521c395, 0x8295d297]],
    [2, 0, 0, [2, 3, 3, 2, 1, NaN], [11, 11, 0xd96340dd, 0x46c47ce8]],
    [2, 3, 2, [64, 64, 64, 64, 64, 64], [4225, 24576, 0xbbe36bcd, 0xad5451e5]],
    [2, 3, 2, [0, 4, 4, 4, 2, 2], [0, 0, 0x811c9dc5, 0x811c9dc5]],
  ];
  // A pair of adjacent quads traverse their common vertical edge in
  // opposite directions. In 16.16 units, odd 2.0 splits halfway between
  // 1 and 3 segments. Even 3.0 is halfway between 2 and 4 segments.
  const edges = [
    [2, 2, [0,10923,54613,65536]],
    [3, 3, [0,24576,32768,40960,65536]],
  ];
  for (const [mode,factor] of edges) {
    cases.push([2, mode, 2, [4,3,factor,5,2,3], null]);
    cases.push([2, mode, 3, [factor,5,3,2,4,4], null]);
  }
  const device = await (await navigator.gpu.requestAdapter()).requestDevice();
  try {
    device.pushErrorScope("validation");
    const buffer = (size, usage, data) => {
      const result = device.createBuffer({ size, usage, mappedAtCreation: !!data });
      if (data) {
        new Uint8Array(result.getMappedRange()).set(new Uint8Array(data.buffer));
        result.unmap();
      }
      return result;
    };
    const storage = GPUBufferUsage.STORAGE | GPUBufferUsage.COPY_SRC;
    const counts = buffer(16, storage);
    const points = buffer(4225 * 16, storage);
    const indices = buffer(24576 * 4, storage);
    const hull = buffer(16, GPUBufferUsage.UNIFORM, new Uint32Array([1, 0, 0, 0]));
    const stride = counts.size + points.size + indices.size;
    const readback = buffer(cases.length * stride, GPUBufferUsage.MAP_READ | GPUBufferUsage.COPY_DST);
    const pipeline = await Promise.all(sources.map(async (code) => {
      const module = device.createShaderModule({ code });
      return device.createComputePipelineAsync({ layout: "auto", compute: { module, entryPoint: "subdivide" } });
    }));
    const commands = device.createCommandEncoder();
    cases.forEach(([domain, mode, out, factors], row) => {
      const storageFactors = new Float32Array(8);
      storageFactors.set(factors);
      const patch = buffer(32, GPUBufferUsage.STORAGE, storageFactors);
      const params = buffer(48, GPUBufferUsage.UNIFORM,
        new Uint32Array([1, 2, 0, 0, 0, 1, 2, 3, 4, 5, mode, out]));
      const group = device.createBindGroup({
        layout: pipeline[domain].getBindGroupLayout(0),
        entries: [patch, points, indices, counts, params, hull].map((item, binding) => ({
          binding, resource: { buffer: item },
        })),
      });
      const pass = commands.beginComputePass();
      pass.setPipeline(pipeline[domain]);
      pass.setBindGroup(0, group);
      pass.dispatchWorkgroups(1);
      pass.end();
      commands.copyBufferToBuffer(counts, 0, readback, row * stride, counts.size);
      commands.copyBufferToBuffer(points, 0, readback, row * stride + counts.size, points.size);
      commands.copyBufferToBuffer(indices, 0, readback, row * stride + counts.size + points.size, indices.size);
    });
    device.queue.submit([commands.finish()]);
    const error = await device.popErrorScope();
    if (error) throw Error(error.message);
    await readback.mapAsync(GPUMapMode.READ);
    const output = new Uint32Array(readback.getMappedRange());
    const hash = (h, word) => Math.imul(h ^ word, 16777619) >>> 0;
    const mismatches = [];
    cases.forEach(([domain, mode, out, factors, expected], row) => {
      const at = row * stride / 4;
      const np = output[at], ni = output[at + 1];
      if (expected === null) {
        const right = (row - cases.length) % 2 === 0;
        const uv = new Float32Array(output.buffer, (at + 4) * 4, np * 4);
        const edge = [];
        for (let i = 0; i < np; ++i) {
          if (uv[i*4] === Number(right)) edge.push(uv[i*4+1] * 65536);
        }
        const reference = edges.find(([partition])=>partition===mode)[2];
        if (!right) edge.reverse();
        if (edge.length!==reference.length || edge.some((x,i)=>x!==reference[i]))
          mismatches.push(`adjacent mode ${mode} edge ${right}: ${edge} expected ${reference}`);
        return;
      }
      let hp = 2166136261, hi = 2166136261;
      for (let i = 0; i < np; i++) {
        hp = hash(hash(hp, output[at + 4 + i * 4]), output[at + 5 + i * 4]);
      }
      for (let i = 0; i < ni; i++) hi = hash(hi, output[at + 4 + points.size / 4 + i]);
      const actual = [np, ni, hp, hi];
      if (actual.some((word, i) => word !== expected[i])) {
        mismatches.push(`case ${row}, domain ${domain}, mode ${mode}, output ${out}, factors ${factors}: ${actual} expected ${expected}`);
      }
    });
    readback.unmap();
    if (mismatches.length) throw Error(mismatches.join("\n"));
  } finally {
    device.destroy();
  }
}
