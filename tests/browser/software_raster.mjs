export async function verifySoftwareRaster(coverage, output) {
  const adapter = await navigator.gpu.requestAdapter();
  const device = await adapter.requestDevice();
  try {
    const base = await (await fetch("software-raster.wgsl")).text();
    const paths = [
      ["software-raster-oracle.wgsl"],
      ["software-output.wgsl", "software-output-oracle.wgsl"],
    ];
    const [rasterSource, outputSource] = await Promise.all(paths.map(async (paths) => {
      const sources = await Promise.all(paths.map(async (path) => (await fetch(path)).text()));
      return [base, ...sources].join("\n");
    }));
    await verifyCases(device, rasterSource, "raster_oracle", coverage, 24, 20, 1);
    await verifyCases(device, outputSource, "output_oracle", output, 48, 28, 20);
  } finally {
    device.destroy();
  }
}

async function verifyCases(device, code, entryPoint, words, stride, expectedStart, resultWidth) {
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
