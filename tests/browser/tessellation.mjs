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
