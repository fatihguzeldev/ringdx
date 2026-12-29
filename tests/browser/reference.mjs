// Hand-written WebGPU reference for the exact FVF mesh ranges in fixture.rs.
export async function reference(adapter, code, canvas, grant) {
  const device = await adapter.requestDevice(grant?.request);
  if (grant) {
    const features = [...device.features].sort();
    if (JSON.stringify(features) !== JSON.stringify(grant.features))
      throw Error("Reference and RingDX feature grants differ");
    for (const [key, value] of Object.entries(grant.limits)) {
      if (device.limits[key] !== value)
        throw Error(`Reference limit ${key}=${device.limits[key]}, RingDX=${value}`);
    }
  }
  const errors = [];
  device.addEventListener("uncapturederror", (event) =>
    errors.push(event.error.message),
  );
  const { queue } = device;
  const colors =
    GPUTextureUsage.RENDER_ATTACHMENT |
    GPUTextureUsage.COPY_SRC |
    GPUTextureUsage.TEXTURE_BINDING;
  const target = device.createTexture({
    size: [64, 64],
    format: "bgra8unorm",
    usage: colors,
  });
  const targetView = target.createView();
  const texture = device.createTexture({
    size: [1, 1],
    format: "bgra8unorm",
    usage: GPUTextureUsage.TEXTURE_BINDING | GPUTextureUsage.COPY_DST,
  });
  const white = Uint8Array.of(255, 255, 255, 255),
    cyan = Uint8Array.of(255, 255, 0, 255);
  const update = (bytes) =>
    queue.writeTexture({ texture }, bytes, { bytesPerRow: 4 }, [1, 1]);
  update(white);
  const module = device.createShaderModule({ code });
  const layout = device.createBindGroupLayout({
    entries: [
      { binding: 0, visibility: GPUShaderStage.FRAGMENT, texture: {} },
      { binding: 2, visibility: GPUShaderStage.FRAGMENT, texture: {} },
      { binding: 1, visibility: GPUShaderStage.FRAGMENT, sampler: {} },
    ],
  });
  const displayLayout = device.createPipelineLayout({
    bindGroupLayouts: [layout],
  });
  const constantsLayout = device.createBindGroupLayout({
    entries: [
      {
        binding: 0,
        visibility: GPUShaderStage.FRAGMENT,
        buffer: { type: "uniform" },
      },
    ],
  });
  const constantsBuffer = device.createBuffer({
    size: 96,
    usage: GPUBufferUsage.UNIFORM | GPUBufferUsage.COPY_DST,
  });
  queue.writeBuffer(
    constantsBuffer,
    0,
    new Float32Array([1, 1, 1, 1, ...Array(20).fill(0)]),
  );
  const constantsGroup = device.createBindGroup({
    layout: constantsLayout,
    entries: [{ binding: 0, resource: { buffer: constantsBuffer } }],
  });
  const pipelineLayout = device.createPipelineLayout({
    bindGroupLayouts: [layout, layout, constantsLayout],
  });
  const sampler = device.createSampler({
    addressModeU: "repeat",
    addressModeV: "repeat",
  });
  const bind = (view) =>
    device.createBindGroup({
      layout,
      entries: [
        { binding: 0, resource: view },
        { binding: 2, resource: view },
        { binding: 1, resource: sampler },
      ],
    });
  const group = bind(texture.createView());
  const vertexLayout = {
    arrayStride: 64,
    attributes: [
      { shaderLocation: 0, offset: 0, format: "float32x4" },
      { shaderLocation: 1, offset: 16, format: "float32x4" },
      { shaderLocation: 2, offset: 32, format: "float32x2" },
      { shaderLocation: 3, offset: 40, format: "float32x2" },
      { shaderLocation: 4, offset: 48, format: "float32x4" },
    ],
  };
  const pipeline = (blend) =>
    device.createRenderPipeline({
      layout: pipelineLayout,
      vertex: { module, entryPoint: "vs", buffers: [vertexLayout] },
      fragment: {
        module,
        entryPoint: "fs",
        constants: { stage0_rgb: 66052, stage0_a: 514 },
        targets: [{ format: "bgra8unorm", blend }],
      },
      primitive: { topology: "triangle-list" },
    });
  const over = { srcFactor: "src-alpha", dstFactor: "one-minus-src-alpha" };
  const pipes = [pipeline(), pipeline({ color: over, alpha: over })];
  const data = new Float32Array(300 * 16);
  for (let i = 0; i < 100; i++) {
    const x = (i % 10) * 6,
      y = Math.floor(i / 10) * 6;
    [
      [x, y],
      [x + 4, y],
      [x, y + 4],
    ].forEach(([sx, sy], v) =>
      data.set(
        [
          (2 * sx + 1) / 64 - 1,
          1 - (2 * sy + 1) / 64,
          0.5,
          1,
          1,
          0,
          1,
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
        (i * 3 + v) * 16,
      ),
    );
  }
  const vertex = device.createBuffer({
    size: data.byteLength,
    usage: GPUBufferUsage.VERTEX | GPUBufferUsage.COPY_DST,
  });
  queue.writeBuffer(vertex, 0, data);
  const indices = Uint32Array.from({ length: 300 }, (_, i) => i % 3);
  const index = device.createBuffer({
    size: indices.byteLength,
    usage: GPUBufferUsage.INDEX | GPUBufferUsage.COPY_DST,
  });
  queue.writeBuffer(index, 0, indices);
  const ctx = canvas.getContext("webgpu"),
    format = navigator.gpu.getPreferredCanvasFormat();
  ctx.configure({ device, format });
  const screen = device.createRenderPipeline({
    layout: displayLayout,
    vertex: { module, entryPoint: "screen" },
    fragment: { module, entryPoint: "present", targets: [{ format }] },
    primitive: { topology: "triangle-list" },
  });
  const displayGroup = bind(targetView);
  let encoder;
  function range(start, end, changed) {
    encoder = device.createCommandEncoder();
    const pass = encoder.beginRenderPass({
      colorAttachments: [
        {
          view: targetView,
          loadOp: start ? "load" : "clear",
          clearValue: [0, 0, 0, 1],
          storeOp: "store",
        },
      ],
    });
    pass.setPipeline(pipes[Number(changed)]);
    pass.setBindGroup(0, group);
    pass.setBindGroup(1, group);
    pass.setBindGroup(2, constantsGroup);
    pass.setVertexBuffer(0, vertex);
    pass.setIndexBuffer(index, "uint32");
    for (let i = start; i < end; i++) pass.drawIndexed(3, 1, i * 3, i * 3);
    pass.end();
  }
  return {
    errors,
    features: [...device.features],
    limits: {
      maxTextureDimension2D: device.limits.maxTextureDimension2D,
      maxBufferSize: device.limits.maxBufferSize,
    },
    frame(ordered) {
      if (ordered) {
        update(white);
        range(0, 50, false);
        queue.submit([encoder.finish()]);
        update(cyan);
        range(50, 100, true);
      } else range(0, 100, false);
    },
    submit() {
      queue.submit([encoder.finish()]);
    },
    wait() {
      return queue.onSubmittedWorkDone();
    },
    present() {
      const cmd = device.createCommandEncoder(),
        pass = cmd.beginRenderPass({
          colorAttachments: [
            {
              view: ctx.getCurrentTexture().createView(),
              loadOp: "clear",
              clearValue: [0, 0, 0, 1],
              storeOp: "store",
            },
          ],
        });
      pass.setPipeline(screen);
      pass.setBindGroup(0, displayGroup);
      pass.draw(3);
      pass.end();
      queue.submit([cmd.finish()]);
    },
    async pixels() {
      const buffer = device.createBuffer({
        size: 16384,
        usage: GPUBufferUsage.COPY_DST | GPUBufferUsage.MAP_READ,
      });
      const cmd = device.createCommandEncoder();
      cmd.copyTextureToBuffer(
        { texture: target },
        { buffer, bytesPerRow: 256 },
        [64, 64],
      );
      queue.submit([cmd.finish()]);
      await buffer.mapAsync(GPUMapMode.READ);
      const data = new Uint8Array(buffer.getMappedRange()).slice();
      buffer.unmap();
      buffer.destroy();
      return data;
    },
  };
}
