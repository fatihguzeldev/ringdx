export async function verifySoftwareRaster(coverage, output, color, fragment) {
  const adapter = await navigator.gpu.requestAdapter();
  const device = await adapter.requestDevice();
  try {
    const base = await Promise.all(["texel-encoding.wgsl", "software-raster.wgsl"].map(async (path) => (await fetch(path)).text()));
    const paths = [
      ["software-raster-oracle.wgsl"],
      ["software-output.wgsl", "software-output-oracle.wgsl"],
      ["software-output.wgsl", "normalized-color.wgsl", "software-color.wgsl", "software-color-oracle.wgsl"],
      ["software-output.wgsl", "software-fragment-oracle.wgsl"],
    ];
    const [rasterSource, outputSource, colorSource, fragmentOracle] = await Promise.all(paths.map(async (paths) => {
      const sources = await Promise.all(paths.map(async (path) => (await fetch(path)).text()));
      return [...base, ...sources].join("\n");
    }));
    await verifyCases(device, rasterSource, "raster_oracle", coverage, 24, 20, 1);
    await verifyCases(device, outputSource, "output_oracle", output, 48, 28, 20);
    await verifyCases(device, colorSource, "color_oracle", color, 168, 136, 32);
    const vertexSources = await Promise.all(["ordered-vertex.wgsl", "ordered-vertex-oracle.wgsl"]
      .map(async (path) => (await fetch(path)).text()));
    await verifyCases(device, vertexSources.join("\n"), "ordered_vertex_oracle", new Uint32Array([
      5, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 5, 36659,
      8, 2, 1, 1, 3, 1, 3, 0, 0xffffffff, 2, 4, 6, 0, 0, 14, 654430,
      3, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    ]), 16, 14, 2, "seed_ordered_vertex");
    const floatBits = (value) => new Uint32Array(new Float32Array([value]).buffer)[0];
    const words = new Uint32Array([
      1, 8388608, 0, 0, 1, 4194304, 0x3e800000, 0x3f000000,
      4, 8388608, 0, 0, 4, 4194304, 0x3e800000, 0x3f000000,
      8, 8388608, 0, 0, 8, 4194304, 0x3e800000, 0x3f000000,
      8, 2097152, 0, 0, 0, 2097152, 0x3e800000, 0x3f000000,
      0, 256, 256, 0, floatBits(2 / 11), floatBits(0.25), floatBits(0.5), floatBits(0.6875),
      0, 512, 768, 0, floatBits(2 / 3), floatBits(0.46875), floatBits(0.5), floatBits(0.1875),
    ]);
    await verifyCases(device, fragmentOracle + "\n" + fragment, "fragment_oracle", words, 8, 4, 4);
  } finally {
    device.destroy();
  }
}

async function verifyCases(device, code, entryPoint, words, stride, expectedStart, resultWidth, producer) {
  device.pushErrorScope("validation");
  const module = device.createShaderModule({ code });
  const diagnostics = (await module.getCompilationInfo()).messages.filter((message) => message.type === "error");
  if (diagnostics.length)
    throw Error(diagnostics.map(({ lineNum, message }) => `${lineNum}: ${message}`).join("\n"));
  const pipeline = await device.createComputePipelineAsync({ layout: "auto", compute: { module, entryPoint } });
  const cases = device.createBuffer({
    size: words.byteLength,
    usage: GPUBufferUsage.STORAGE | GPUBufferUsage.COPY_DST,
  });
  const count = words.length / stride;
  const result = device.createBuffer({
    size: count * resultWidth * 4,
    usage: GPUBufferUsage.STORAGE | GPUBufferUsage.COPY_SRC,
  });
  const readback = device.createBuffer({
    size: result.size,
    usage: GPUBufferUsage.MAP_READ | GPUBufferUsage.COPY_DST,
  });
  device.queue.writeBuffer(cases, 0, words);
  const bind = device.createBindGroup({
    layout: pipeline.getBindGroupLayout(0),
    entries: [cases, result].map((buffer, binding) => ({
      binding, resource: { buffer },
    })),
  });
  const commands = device.createCommandEncoder();
  if (producer) {
    const prepare = await device.createComputePipelineAsync({
      layout: "auto",
      compute: { module, entryPoint: producer },
    });
    const bind = device.createBindGroup({
      layout: prepare.getBindGroupLayout(0),
      entries: [{ binding: 0, resource: { buffer: cases } }],
    });
    const pass = commands.beginComputePass();
    pass.setPipeline(prepare);
    pass.setBindGroup(0, bind);
    pass.dispatchWorkgroups(Math.ceil(count / 64));
    pass.end();
  }
  const pass = commands.beginComputePass();
  pass.setPipeline(pipeline);
  pass.setBindGroup(0, bind);
  pass.dispatchWorkgroups(Math.ceil(count / 64));
  pass.end();
  commands.copyBufferToBuffer(result, 0, readback, 0, readback.size);
  device.queue.submit([commands.finish()]);
  const validation = await device.popErrorScope();
  if (validation) throw Error(validation.message);
  await readback.mapAsync(GPUMapMode.READ);
  const outputs = new Uint32Array(readback.getMappedRange());
  for (let i = 0; i < count; i++) {
    for (let slot = 0; slot < resultWidth; slot++) {
      const actual = outputs[resultWidth * i + slot];
      const expected = words[stride * i + expectedStart + slot];
      if (actual !== expected)
        throw Error(`${entryPoint} case ${i}, result ${slot}: ${actual} expected ${expected}`);
    }
  }
  readback.unmap();
}
