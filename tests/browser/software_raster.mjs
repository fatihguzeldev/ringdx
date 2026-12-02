export async function verifySoftwareRaster(words) {
  const adapter = await navigator.gpu.requestAdapter();
  const device = await adapter.requestDevice();
  device.pushErrorScope("validation");
  try {
    const code = await Promise.all(
      ["software-raster.wgsl", "software-raster-oracle.wgsl"].map(
        async (path) => (await fetch(path)).text(),
      ),
    );
    const module = device.createShaderModule({ code: code.join("\n") });
    const pipeline = await device.createComputePipelineAsync({
      layout: "auto",
      compute: { module, entryPoint: "raster_oracle" },
    });
    const cases = device.createBuffer({
      size: words.byteLength,
      usage: GPUBufferUsage.STORAGE | GPUBufferUsage.COPY_DST,
    });
    const count = words.length / 24;
    const result = device.createBuffer({
      size: count * 4,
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
    const masks = new Uint32Array(readback.getMappedRange());
    for (let i = 0; i < count; i++) {
      const expected = words[24 * i + 20];
      if (masks[i] !== expected)
        throw Error(`Software raster case ${i}: mask ${masks[i]} expected ${expected}`);
    }
    readback.unmap();
  } finally {
    device.destroy();
  }
}
