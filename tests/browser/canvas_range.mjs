export async function verifyCanvasRange(probe, video) {
  // Observe the actual GPU values before browser compositing or display clamping.
  const canvas = document.createElement("canvas");
  const context = canvas.getContext("webgpu");
  const configure = context.configure;
  const samples = [];
  let configured;
  context.configure = function (options) {
    // Simulate a browser that silently ignores toneMapping on resize.
    configured = { ...options, usage: options.usage | GPUTextureUsage.COPY_SRC };
    if (canvas.height === 2) delete configured.toneMapping;
    return configure.call(this, configured);
  };
  const submit = GPUQueue.prototype.submit;
  const getTexture = context.getCurrentTexture;
  const sample = (texture, levels) => {
    const { device, format } = configured;
    const buffer = device.createBuffer({
      size: 256, usage: GPUBufferUsage.COPY_DST | GPUBufferUsage.MAP_READ,
    });
    const encoder = device.createCommandEncoder();
    encoder.copyTextureToBuffer({ texture }, { buffer, bytesPerRow: 256 }, [4, 1, 1]);
    submit.call(device.queue, [encoder.finish()]);
    samples.push({ buffer, format, levels, extended: format === "rgba16float" });
  };
  try {
    probe.verify_dxgi_canvas_range(canvas, (extended) => {
      if (extended !== (configured.format === "rgba16float") || (canvas.height === 2 && extended))
        throw Error("canvas range mismatch after negotiation");
      sample(getTexture.call(context), [-0.5, 0.25, 1, 2]);
    });
    if (samples.length !== 4) throw Error("missing DXGI canvas sample");

    // A waitable flip retires after the compositor has borrowed the texture.
    // Enqueue the test copy while the submitted texture is still current.
    const flipLevels = [[2, 2, -0.5, 2], [2, 0.25, 0.25, -0.5], [2, 2, 2, 2], [-0.5, -0.5, -0.5, -0.5]];
    let current;
    context.getCurrentTexture = function () {
      current = getTexture.call(this);
      return current;
    };
    GPUQueue.prototype.submit = function (commands) {
      const result = submit.call(this, commands);
      if (current && this === configured.device.queue) {
        const levels = flipLevels[samples.length - 4];
        sample(current, levels);
        // Capturing the canvas may release its current texture on WebKit.
        if (!levels) video?.capture?.(canvas);
        current = null;
      }
      return result;
    };
    let ranges;
    try {
      ranges = await probe.verify_dxgi_waitable_range(
        canvas, video?.data ?? new Uint8Array(), video?.pitch ?? 0, video?.flags ?? 0);
    } finally {
      delete context.getCurrentTexture;
      GPUQueue.prototype.submit = submit;
    }
    const count = video ? 5 : 4;
    if (samples.length !== count + 4 || ranges.length !== count || ranges[2] !== 0 ||
        (video && ranges[4] !== 0) ||
        ranges[0] !== ranges[1] || ranges[0] !== ranges[3] ||
        ranges.some((range, i) => range !== Number(samples[i + 4].extended))) {
      throw Error(`waitable DXGI canvas range mismatch: ${ranges}, ${samples.map(s => s.format)}`);
    }
    for (const { buffer, format, extended, levels } of samples) {
      await buffer.mapAsync(GPUMapMode.READ);
      const bytes = new DataView(buffer.getMappedRange());
      if (!levels) {
        // The processor writes display-encoded RGB scaled to half intensity.
        for (let x = 0; x < 4; x++) {
          for (let channel = 0; channel < 3; channel++) {
            const actual = bytes.getUint8(4 * x + channel);
            if (Math.abs(actual - video.expected) > 3)
              throw Error(`waitable video sample ${x} channel ${channel}: ${actual} vs ${video.expected}`);
          }
        }
        buffer.unmap();
        continue;
      }
      for (const [i, linear] of levels.entries()) {
        const encoded = Math.sign(linear) * (1.055 * Math.abs(linear) ** (1 / 2.4) - 0.055);
        const expected = extended ? encoded : Math.max(0, Math.min(1, encoded));
        const half = bytes.getUint16(8 * i, true);
        const actual = extended
          ? (half & 32768 ? -1 : 1) * 2 ** (((half >> 10) & 31) - 15) * (1 + (half & 1023) / 1024)
          : bytes.getUint8(4 * i + (format === "bgra8unorm" ? 2 : 0)) / 255;
        if (Math.abs(actual - expected) > 0.004)
          throw Error(`canvas ${format} sample ${i} expected ${expected}, got ${actual}`);
      }
      buffer.unmap();
    }
    return samples.map(({ format, extended }) => ({ format, extended }));
  } finally {
    delete context.configure;
    for (const { buffer } of samples) buffer.destroy();
  }
}
