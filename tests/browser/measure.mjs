import { verifyD3d10DrawAuto } from "./d3d10_draw_auto.mjs";
import { verifySoftwareRaster } from "./software-raster.mjs";
import { pairedFrames, pairedGpu } from "./paired.mjs";
import { gpuTimers } from "./gpu-time.mjs";
import { reference } from "./reference.mjs";

import { verifyFixedTessellation, verifyTessellationShaders } from "./tessellation.mjs";

const errors = [];
addEventListener("error", (e) => errors.push(e.message));
addEventListener("unhandledrejection", (e) => errors.push(String(e.reason)));

async function measureDrawUploads(probe) {
  const counts = { buffers: 0, bindGroups: 0, writes: 0 };
  const methods = [
    [GPUDevice.prototype, "createBuffer", "buffers"],
    [GPUDevice.prototype, "createBindGroup", "bindGroups"],
    [GPUQueue.prototype, "writeBuffer", "writes"],
  ];
  const restore = methods.map(([owner, method, key]) => {
    const original = owner[method];
    owner[method] = function (...args) {
      counts[key]++;
      return original.apply(this, args);
    };
    return () => { owner[method] = original; };
  });
  try {
    await probe.verify_draw_uploads();
    return counts;
  } finally {
    for (const undo of restore) undo();
  }
}

async function verifyDxgiWaitable(probe) {
  const canvas = document.createElement("canvas");
  canvas.width = 4;
  canvas.height = 2;
  const done = GPUQueue.prototype.onSubmittedWorkDone;
  const render = GPUCommandEncoder.prototype.beginRenderPass;
  const copy = GPUCommandEncoder.prototype.copyTextureToTexture;
  const gate = Promise.withResolvers();
  let armed = false;
  let handedOff = false;
  let held = 0;
  GPUCommandEncoder.prototype.beginRenderPass = function (...args) {
    if (armed && this.label === "DirectX transformed present") handedOff = true;
    return render.apply(this, args);
  };
  GPUCommandEncoder.prototype.copyTextureToTexture = function (...args) {
    if (armed && this.label === "DirectX identity present") handedOff = true;
    return copy.apply(this, args);
  };
  GPUQueue.prototype.onSubmittedWorkDone = function (...args) {
    const completion = done.apply(this, args);
    if (!handedOff || held) return completion;
    held++;
    return Promise.all([completion, gate.promise]).then(() => undefined);
  };
  try {
    await verify(probe, "verify_dxgi_waitable", canvas, () => {
      armed = true;
    }, () => {
      if (held !== 1) throw Error("DXGI waitable test did not intercept the compositor queue fence");
      gate.resolve();
    });
  } finally {
    gate.resolve();
    GPUQueue.prototype.onSubmittedWorkDone = done;
    GPUCommandEncoder.prototype.beginRenderPass = render;
    GPUCommandEncoder.prototype.copyTextureToTexture = copy;
  }
}

async function verifyDxgiMedia(probe) {
  const canvas = document.createElement("canvas");
  canvas.width = 4;
  canvas.height = 2;
  const capture = new OffscreenCanvas(4, 2).getContext("2d");
  const levels = [[0, 0, 255, 0, 0, 0, 255, 0], [0, 0, 0, 0, 16, 16, 235, 235]];
  const map = GPUBuffer.prototype.mapAsync;
  const render = GPUCommandEncoder.prototype.beginRenderPass;
  const copy = GPUCommandEncoder.prototype.copyTextureToTexture;
  let maps = 0;
  let passes = 0;
  let copies = 0;
  let transformed = 0;
  let identity = 0;
  let frames = 0;
  GPUBuffer.prototype.mapAsync = function (...args) {
    maps++;
    return map.apply(this, args);
  };
  GPUCommandEncoder.prototype.beginRenderPass = function (...args) {
    if (this.label === "DXGI video composite") passes++;
    if (this.label === "DirectX transformed present") transformed++;
    return render.apply(this, args);
  };
  GPUCommandEncoder.prototype.copyTextureToTexture = function (...args) {
    if (this.label === "DXGI video composite") copies++;
    if (this.label === "DirectX identity present") identity++;
    return copy.apply(this, args);
  };
  try {
    await verify(probe, "verify_dxgi_media", canvas, (frame) => {
      capture.clearRect(0, 0, 4, 2);
      capture.drawImage(canvas, 0, 0);
      const bytes = capture.getImageData(0, 0, 4, 2).data;
      for (let offset = 0; offset < bytes.length; offset += 4) {
        const pixel = offset / 4;
        const gray = levels[frame]?.[pixel];
        let expected = [gray, gray, gray, 255];
        if (frame === 2) {
          expected = [255, 68, 128, 255];
        } else if (frame === 3) {
          expected = pixel === 5 ? [50, 50, 50, 255] : pixel === 6 ? [60, 60, 60, 255] : [5, 0, 0, 255];
        } else if (frame === 4) {
          expected = Array(3).fill((pixel + 1) * 10).concat(255);
        } else if (frame === 5) {
          expected = [255, 0, 0, 128];
        }
        if (expected.some((channel, component) => Math.abs(channel - bytes[offset + component]) > 1)) {
          throw Error(`DXGI media frame ${frame}, pixel ${offset / 4} expected ${expected}, got ${bytes.slice(offset, offset + 4)}`);
        }
      }
      frames++;
    }, () => maps);
  } finally {
    GPUBuffer.prototype.mapAsync = map;
    GPUCommandEncoder.prototype.beginRenderPass = render;
    GPUCommandEncoder.prototype.copyTextureToTexture = copy;
  }
  if (frames !== 6 || passes !== 3 || copies !== 0 || transformed !== 2 || identity !== 1 || maps !== 0) {
    throw Error(`DXGI media measured ${frames} frames, ${passes} video passes, ${copies} video copies, ${transformed} transformed passes, ${identity} identity copies, ${maps} maps`);
  }
}

async function verifyCanvasRange(probe, video) {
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
        sample(current, flipLevels[samples.length - 4]);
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

async function verifyDxgiD3d11(probe) {
  const ranges = await verifyCanvasRange(probe);
  const canvas = document.createElement("canvas");
  canvas.width = 4;
  canvas.height = 2;
  const expected = [[255, 64, 0, 255], [0, 128, 255, 255], [64, 255, 0, 255], [255, 128, 64, 255], [64, 128, 255, 255], [64, 255, 0, 255], [255, 0, 64, 255]];
  const original = GPUDevice.prototype.createTexture;
  const copyTexture = GPUCommandEncoder.prototype.copyTextureToTexture;
  const beginRender = GPUCommandEncoder.prototype.beginRenderPass;
  let failAfter = 0;
  let captures = 0;
  let finalCopies = 0;
  let transformedPasses = 0;
  GPUCommandEncoder.prototype.beginRenderPass = function (...args) {
    if (this.label === "DirectX transformed present") transformedPasses++;
    return beginRender.apply(this, args);
  };
  GPUCommandEncoder.prototype.copyTextureToTexture = function (...args) {
    if (this.label === "DirectX identity present") finalCopies++;
    return copyTexture.apply(this, args);
  };
  GPUDevice.prototype.createTexture = function (descriptor) {
    if (failAfter && --failAfter === 0) {
      descriptor = {
        ...descriptor,
        size: { width: this.limits.maxTextureDimension2D + 1, height: 1 },
      };
    }
    return original.call(this, descriptor);
  };
  try {
    await probe.verify_dxgi_d3d11(canvas, (frame) => {
      const copy = new OffscreenCanvas(canvas.width, canvas.height);
      const context = copy.getContext("2d");
      context.drawImage(canvas, 0, 0);
      const pixels = context.getImageData(0, 0, copy.width, copy.height).data;
      const mismatch = pixels.findIndex((byte, i) => {
        if (frame !== 7) return byte !== expected[frame][i % 4];
        const pixel = Math.floor(i / 4);
        const top = Math.floor(pixel / copy.width) === 0;
        const left = pixel % copy.width < copy.width / 2;
        const red = top ? (left ? 63 : 191) : (left ? 0 : 127);
        return byte !== [red, 0, 0, 255][i % 4];
      });
      if (mismatch !== -1)
        throw Error(`DXGI frame ${frame}, byte ${mismatch}: ${pixels[mismatch]}`);
      captures++;
    }, () => { failAfter = 2; });
    if (failAfter || captures !== 13 || transformedPasses !== 1)
      throw Error("DXGI fixture missed a frame or the replacement allocation failure");
    if (navigator.gpu.getPreferredCanvasFormat() === "bgra8unorm" && finalCopies !== 14)
      throw Error(`DXGI BGRA presentation missed the identity copy route (${finalCopies})`);
    return { ranges, captures, finalCopies, transformedPasses };
  } finally {
    GPUDevice.prototype.createTexture = original;
    GPUCommandEncoder.prototype.copyTextureToTexture = copyTexture;
    GPUCommandEncoder.prototype.beginRenderPass = beginRender;
  }
}

async function verifyRendererLoss(setup) {
  const requestDevice = GPUAdapter.prototype.requestDevice;
  for (const internalError of [false, true]) {
    let gpu;
    GPUAdapter.prototype.requestDevice = async function (...args) {
      gpu = await requestDevice.apply(this, args);
      return gpu;
    };
    let probe;
    try {
      probe = await setup();
    } finally {
      GPUAdapter.prototype.requestDevice = requestDevice;
    }
    try {
      if (probe.removed()) throw Error("new device already removed");
      if (internalError) {
        gpu.dispatchEvent(new GPUUncapturedErrorEvent("uncapturederror", {
          error: new GPUInternalError("injected renderer failure"),
        }));
      } else {
        gpu.destroy();
        await gpu.lost;
      }
      if (!probe.removed())
        throw Error(`renderer still reports ready after ${internalError ? "internal failure" : "GPU loss"}`);
    } finally {
      gpu.destroy();
      probe.free();
    }
  }
}

async function verifyModernD3d11(probe) {
  const canvas = document.createElement("canvas");
  canvas.width = 12;
  canvas.height = 8;
  const passes = [];
  const operations = new WeakMap();
  let resourceGroups = 0;
  let resourceSamplers = 0;
  const anisotropic = [];
  const anisotropicSamplers = new WeakMap();
  const anisotropicGroups = new WeakMap();
  const anisotropicBinds = [];
  const createLayout = GPUDevice.prototype.createBindGroupLayout;
  const layoutSignatures = new WeakMap();
  const physicalBindings = [];
  const duplicated = [];
  GPUDevice.prototype.createBindGroupLayout = function (descriptor) {
    const result = createLayout.call(this, descriptor);
    layoutSignatures.set(result, JSON.stringify(descriptor.entries));
    return result;
  };
  const group = GPUDevice.prototype.createBindGroup;
  const sampler = GPUDevice.prototype.createSampler;
  GPUDevice.prototype.createBindGroup = function (descriptor) {
    const result = group.call(this, descriptor);
    if (descriptor.label === "Direct3D shader resources") {
      resourceGroups++;
      const signature = layoutSignatures.get(descriptor.layout);
      const bindings = [...descriptor.entries].map(entry => entry.resource);
      if (signature && bindings.length === 2) {
        const seen = physicalBindings.find(old => old.signature === signature &&
          old.bindings.every((resource, index) => resource === bindings[index]));
        if (seen && seen.layout !== descriptor.layout) {
          duplicated.push([descriptor.entries[0].binding, descriptor.entries[1].binding]);
        } else {
          physicalBindings.push({signature, layout: descriptor.layout, bindings});
        }
      }

      for (const entry of descriptor.entries) {
        const max = anisotropicSamplers.get(entry.resource);
        if (max !== undefined) anisotropicGroups.set(result, max);
      }
    }
    return result;
  };
  GPUDevice.prototype.createSampler = function (descriptor) {
    const result = sampler.call(this, descriptor);
    if (descriptor?.label === "Direct3D sampler state") {
      resourceSamplers++;
      if (descriptor.maxAnisotropy > 1) {
        anisotropicSamplers.set(result, descriptor.maxAnisotropy);
        anisotropic.push([descriptor.maxAnisotropy, descriptor.minFilter,
                          descriptor.magFilter, descriptor.mipmapFilter]);
      }
    }
    return result;
  };
  const begin = GPUCommandEncoder.prototype.beginRenderPass;
  GPUCommandEncoder.prototype.beginRenderPass = function (descriptor) {
    const pass = begin.call(this, descriptor);
    if (descriptor.label === "Direct3D modern draws") {
      const counts = [0, 0, 0, 0];
      passes.push(counts);
      operations.set(pass, counts);
    }
    return pass;
  };
  const restore = ["setPipeline", "setVertexBuffer", "setIndexBuffer", "setBindGroup"].map((name, index) => {
    const original = GPURenderPassEncoder.prototype[name];
    GPURenderPassEncoder.prototype[name] = function (...args) {
      const counts = operations.get(this);
      if (counts) counts[index]++;
      if (name === "setBindGroup" && anisotropicGroups.has(args[1]))
        anisotropicBinds.push(anisotropicGroups.get(args[1]));
      return original.apply(this, args);
    };
    return () => { GPURenderPassEncoder.prototype[name] = original; };
  });
  const background = [0, 0, 255, 255];
  const colors = [
    [[128, 64, 32, 255], [32, 128, 64, 255]],
    [[128, 64, 32, 255], [32, 128, 64, 255]],
    [[128, 64, 32, 255], [32, 128, 128, 255]],
    [[64, 0, 128, 255], [0, 32, 128, 255]],
    [[32, 64, 191, 255], background],
    [[0, 128, 64, 255], background],
    [[255, 0, 0, 255], [0, 255, 0, 255]],
    [[255, 255, 0, 255], background],
    [background, [0, 255, 255, 255]],
    [[55, 128, 0, 255], [0, 0, 128, 255]],
  ];
  let checks = 0;
  try {
    await probe.verify_modern_d3d11(canvas, () => {
      const copy = new OffscreenCanvas(canvas.width, canvas.height);
      const context = copy.getContext("2d");
      context.drawImage(canvas, 0, 0);
      const [left, right] = colors[checks];
      if (checks === 7 && (resourceGroups !== 3 || resourceSamplers !== 1))
        throw Error(`D3D11 texture binding reuse: ${resourceGroups} groups, ${resourceSamplers} samplers`);
      for (const [x, y, expected] of [
        [1, 6, left],
        [10, 6, right],
        [5, 0, background],
      ]) {
        const got = context.getImageData(x, y, 1, 1).data;
        if (expected.some((channel, index) => channel !== got[index]))
          throw Error(`D3D11 frame ${checks} at ${x},${y}: ${got} expected ${expected}`);
      }
      checks++;
    });
  } finally {
    GPUCommandEncoder.prototype.beginRenderPass = begin;
    GPUDevice.prototype.createBindGroup = group;
    GPUDevice.prototype.createSampler = sampler;
    GPUDevice.prototype.createBindGroupLayout = createLayout;
    for (const undo of restore) undo();
  }
  if (duplicated.length > 0) throw Error("Redundant sampled layouts for the same bindings " + JSON.stringify(duplicated));
  if (checks !== colors.length) throw Error("D3D11 draw fixtures missed a frame");
  const expectedAnisotropic = [4, 16].map(max => [max, "linear", "linear", "linear"]);
  if (JSON.stringify(anisotropic) !== JSON.stringify(expectedAnisotropic) ||
      JSON.stringify(anisotropicBinds) !== JSON.stringify([4, 16, 4, 4]))
    throw Error("D3D11 anisotropic sampler states or reuse: " +
                JSON.stringify([anisotropic, anisotropicBinds]));
  const cachedBindings = [
    [1, 1, 1, 0], [1, 1, 1, 0], [1, 1, 1, 2], [1, 1, 1, 2],
    [1, 1, 0, 0], [1, 1, 0, 0], [1, 1, 0, 2], [1, 1, 0, 2], [1, 20, 0, 2],
  ];
  if (JSON.stringify(passes.slice(0, cachedBindings.length)) !== JSON.stringify(cachedBindings))
    throw Error("D3D11 render pass repeated pipeline or input bindings: " + JSON.stringify(passes));
}

async function verify(candidate, check, ...args) {
  try {
    return await candidate[check](...args);
  } catch (cause) {
    throw Error(check + " failed: " + cause);
  }
}

async function verifyFactorTwo(candidate, maps) {
  const onSubmittedWorkDone = GPUQueue.prototype.onSubmittedWorkDone;
  let completions = 0;
  GPUQueue.prototype.onSubmittedWorkDone = function () {
    completions++;
    return onSubmittedWorkDone.call(this);
  };
  try {
    await verify(candidate, "verify_gpu_deferred_factor_two", maps, () => completions, 0);
    for (const [inject, expected] of [[1, "GPU-to-CPU transfer"], [2, "waited for GPU completion"]]) {
      try {
        await verify(candidate, "verify_gpu_deferred_factor_two", maps, () => completions, inject);
      } catch (cause) {
        if (String(cause).includes(expected)) continue;
        throw cause;
      }
      throw Error("Factor-2 replay accepted an injected " + expected);
    }
  } finally {
    GPUQueue.prototype.onSubmittedWorkDone = onSubmittedWorkDone;
  }
}

async function verifyTypedUavMetadata(candidate) {
  const createBuffer = GPUDevice.prototype.createBuffer;
  const createLayout = GPUDevice.prototype.createBindGroupLayout;
  const uniformSizes = [];
  const layoutBindings = [];
  let oldAllocations = 0;
  GPUDevice.prototype.createBuffer = function (desc) {
    if (desc.label === "Direct3D typed UAV metadata") uniformSizes.push(desc.size);
    if (desc.label === "Direct3D UAV view dimensions") oldAllocations++;
    return createBuffer.call(this, desc);
  };
  GPUDevice.prototype.createBindGroupLayout = function (desc) {
    if (desc.label === "Direct3D compute typed unordered access layout") {
      layoutBindings.push(desc.entries.filter(entry => entry.buffer?.type === "uniform").length);
    }
    return createLayout.call(this, desc);
  };
  try {
    await verify(candidate, "verify_d3d11_typed_uav_metadata");
  } finally {
    GPUDevice.prototype.createBuffer = createBuffer;
    GPUDevice.prototype.createBindGroupLayout = createLayout;
  }
  if (oldAllocations !== 0 || JSON.stringify(uniformSizes) !== "[256,256]" ||
      JSON.stringify(layoutBindings) !== "[1,1]") {
    throw Error("Expected a single typed UAV uniform per dispatch: " +
                JSON.stringify({ uniformSizes, layoutBindings, oldAllocations }));
  }
}

async function verifyCountedUavBindings(candidate) {
  const createBuffer = GPUDevice.prototype.createBuffer;
  const submit = GPUQueue.prototype.submit;
  const windows = [];
  let active;
  GPUDevice.prototype.createBuffer = function (desc) {
    if (active && desc.label === "Direct3D typed atomic UAV contents") {
      active[0]++;
      active[3] += desc.size;
    }
    if (active && desc.label === "Direct3D typed UAV metadata") active[1]++;
    return createBuffer.call(this, desc);
  };
  GPUQueue.prototype.submit = function (buffers) {
    if (active) active[2]++;
    return submit.call(this, buffers);
  };
  const trace = start => {
    if (start) active = [0, 0, 0, 0];
    else {
      windows.push(active);
      active = undefined;
    }
  };
  const { limits } = await navigator.gpu.requestAdapter();
  const configured = Math.min(limits.maxBufferSize, limits.maxStorageBufferBindingSize) >= (1 << 30);
  const bytes = 20 << 20;
  try {
    await verify(candidate, "verify_d3d11_constant_spill", trace);
    if (configured) {
      await verify(candidate, "verify_d3d11_counted_atomic_capacity", bytes, trace);
      await verify(candidate, "verify_d3d11_narrow_uav_capacity", bytes, trace);
    }
  } finally {
    GPUDevice.prototype.createBuffer = createBuffer;
    GPUQueue.prototype.submit = submit;
  }
  const expected = [[1, 1, 2], [1, 1, 2]];
  if (configured) expected.push([1, 1, 1], [1, 1, 1]);
  if (JSON.stringify(windows.map(window => window.slice(0, 3))) !== JSON.stringify(expected) ||
      (configured && windows.slice(-2).some(window => window[3] !== 8 * bytes))) {
    throw Error("D3D11 counted UAV scratch or submission reuse: " + JSON.stringify(windows));
  }
}

async function verifyMultibankUavs(setup) {
  const limits = GPUSupportedLimits.prototype;
  const fields = {
    maxStorageBufferBindingSize: 4096,
    maxStorageBuffersPerShaderStage: 16,
  };
  const descriptors = Object.keys(fields).map((name) =>
    [name, Object.getOwnPropertyDescriptor(limits, name)]);
  for (const [name, descriptor] of descriptors) {
    Object.defineProperty(limits, name, {
      ...descriptor,
      get() { return Math.min(fields[name], descriptor.get.call(this)); },
    });
  }
  let probe;
  try {
    probe = await setup(document.createElement("canvas"));
  } finally {
    for (const [name, descriptor] of descriptors)
      Object.defineProperty(limits, name, descriptor);
  }
  const create = GPUDevice.prototype.createBuffer;
  const banks = [];
  GPUDevice.prototype.createBuffer = function (descriptor) {
    if (descriptor.label === "Direct3D writable buffer arena") banks.push(descriptor.size);
    return create.call(this, descriptor);
  };
  try {
    await verify(probe, "verify_d3d11_extended_uav_slots", true);
    if (banks.length < 8 || banks.some((size) => size > fields.maxStorageBufferBindingSize)) {
      throw Error(`D3D11 expected independently packed compute and pixel banks under the device limit: ${banks}`);
    }
  } finally {
    GPUDevice.prototype.createBuffer = create;
    probe.free();
  }
}

async function verifyPackedTypedUavLoads(setup) {
  const language = Object.getPrototypeOf(navigator.gpu.wgslLanguageFeatures);
  const keys = language.keys;
  language.keys = function* () {
    for (const feature of keys.call(this))
      if (feature !== "readonly_and_readwrite_storage_textures") yield feature;
  };
  let probe;
  try {
    probe = await setup(document.createElement("canvas"));
  } finally {
    language.keys = keys;
  }
  const create = GPUDevice.prototype.createBuffer;
  let packedBuffers = 0;
  GPUDevice.prototype.createBuffer = function (descriptor) {
    if (descriptor.label === "Direct3D typed atomic UAV contents") ++packedBuffers;
    return create.call(this, descriptor);
  };
  try {
    await verify(probe, "verify_d3d11_wide_typed_uavs", false, false);
    if (packedBuffers === 0) throw Error("Mandatory typed UAV loads did not use packed storage");
  } finally {
    GPUDevice.prototype.createBuffer = create;
    probe.free();
  }
}

async function verifySpatialTypedUavAtlas(setup) {
  if (!navigator.gpu.wgslLanguageFeatures.has("readonly_and_readwrite_storage_textures")) return;
  const limits = GPUSupportedLimits.prototype;
  const fields = {
    maxStorageBufferBindingSize: 4096,
    maxStorageTexturesPerShaderStage: 4,
    maxTextureArrayLayers: 2,
    maxTextureDimension2D: 4096,
  };
  const descriptors = Object.keys(fields).map((name) =>
    [name, Object.getOwnPropertyDescriptor(limits, name)]);
  for (const [name, descriptor] of descriptors) {
    Object.defineProperty(limits, name, {
      ...descriptor,
      get() { return Math.min(fields[name], descriptor.get.call(this)); },
    });
  }
  let probe;
  try {
    probe = await setup(document.createElement("canvas"));
  } finally {
    for (const [name, descriptor] of descriptors)
      Object.defineProperty(limits, name, descriptor);
  }
  const create = GPUDevice.prototype.createTexture;
  const atlases = [];
  GPUDevice.prototype.createTexture = function (descriptor) {
    const size = descriptor.size;
    if (descriptor.label === "Direct3D layered typed UAV" && (size.width > 1025 || size.height > 1))
      atlases.push(size);
    return create.call(this, descriptor);
  };
  try {
    await verify(probe, "verify_d3d11_wide_typed_uavs", true, false);
    if (atlases.length < 2 || !atlases.some((size) => size.width > 1025 && size.height > 1))
      throw Error("Expected full-layer writable UAV views to use a spatial atlas");
  } finally {
    GPUDevice.prototype.createTexture = create;
    probe.free();
  }
}

async function verifyLimitedD3d11FeatureLevels(setup) {
  const computeThreads = 256;
  const storageBytes = 128 << 20;
  const requestDevice = GPUAdapter.prototype.requestDevice;
  GPUAdapter.prototype.requestDevice = async function (descriptor) {
    const requiredLimits = {
      ...descriptor.requiredLimits,
      maxComputeInvocationsPerWorkgroup: computeThreads,
      maxStorageBufferBindingSize: storageBytes,
    };
    const device = await requestDevice.call(this, { ...descriptor, requiredLimits });
    if (device.limits.maxComputeInvocationsPerWorkgroup !== computeThreads) {
      throw Error(`expected maxComputeInvocationsPerWorkgroup=${computeThreads}, got ${device.limits.maxComputeInvocationsPerWorkgroup}`);
    }
    if (device.limits.maxStorageBufferBindingSize !== storageBytes) {
      throw Error(`expected maxStorageBufferBindingSize=${storageBytes}, got ${device.limits.maxStorageBufferBindingSize}`);
    }
    return device;
  };
  let limited;
  try {
    limited = await setup(document.createElement("canvas"));
  } finally {
    GPUAdapter.prototype.requestDevice = requestDevice;
  }
  try {
    await verify(limited, "verify_d3d11_level_10_creation");
  } finally {
    limited.free();
  }
}

async function verifyLimitedAtomicPaging(setup) {
  const requestDevice = GPUAdapter.prototype.requestDevice;
  GPUAdapter.prototype.requestDevice = function (options = {}) {
    return requestDevice.call(this, {
      ...options,
      requiredFeatures: (options.requiredFeatures || []).filter(feature =>
        feature !== "bgra8unorm-storage" && feature !== "rg11b10ufloat-renderable" &&
        feature !== "indirect-first-instance"),
      requiredLimits: {
        ...options.requiredLimits,
        maxBufferSize: 256 << 20,
        maxStorageBufferBindingSize: 128 << 20,
      },
    });
  };
  let portable;
  try {
    portable = await setup(document.createElement("canvas"));
  } finally {
    GPUAdapter.prototype.requestDevice = requestDevice;
  }
  await verify(portable, "verify_d3d11_reject_unqualified_device");
  await verify(portable, "verify_d3d11_typed_uav_store_matrix");
  const createBuffer = GPUDevice.prototype.createBuffer;
  const pages = [];
  GPUDevice.prototype.createBuffer = function (desc) {
    if (desc.label === "Direct3D typed atomic UAV contents") pages.push(desc.size);
    return createBuffer.call(this, desc);
  };
  try {
    await verify(portable, "verify_d3d11_atomic_paging");
    await verify(portable, "verify_d3d11_large_compute_buffer_srvs");
    await verify(portable, "verify_d3d11_large_vertex_buffer_srv");
    await verify(portable, "verify_modern_instance_steps", true);
    await verify(portable, "verify_d3d11_large_extended_stage_buffers");
    let maps = 0;
    const mapAsync = GPUBuffer.prototype.mapAsync;
    GPUBuffer.prototype.mapAsync = function (...args) {
      maps++;
      return mapAsync.apply(this, args);
    };
    try {
      await verify(portable, "verify_finite_large_stream_output", 128 << 20, () => maps);
    } finally {
      GPUBuffer.prototype.mapAsync = mapAsync;
    }
  } finally {
    GPUDevice.prototype.createBuffer = createBuffer;
    portable.free();
  }
  if (JSON.stringify(pages) !== "[134217728,32768]") {
    throw Error("D3D11 limited texture atomics page sizes: " + JSON.stringify(pages));
  }
}

async function verifyWideRawPixelUavs(setup, adapter) {
  const limits = {
    maxBufferSize: 1 << 30,
    maxStorageBufferBindingSize: 1 << 30,
    maxStorageBuffersPerShaderStage: 10,
  };
  if (Object.entries(limits).some(([name, value]) => adapter.limits[name] < value)) return;
  const requestDevice = GPUAdapter.prototype.requestDevice;
  let gpu;
  GPUAdapter.prototype.requestDevice = async function (options = {}) {
    gpu = await requestDevice.call(this, {
      ...options,
      requiredLimits: { ...options.requiredLimits, ...limits },
    });
    for (const [name, value] of Object.entries(limits)) {
      if (gpu.limits[name] !== value) throw Error(`expected ${name}=${value}, got ${gpu.limits[name]}`);
    }
    return gpu;
  };
  let limited;
  try {
    limited = await setup(document.createElement("canvas"));
  } finally {
    GPUAdapter.prototype.requestDevice = requestDevice;
  }
  const mapAsync = GPUBuffer.prototype.mapAsync;
  const createBuffer = GPUDevice.prototype.createBuffer;
  const wideAllocations = [];
  let sharedAttachments = 0;
  let pixelArenas = 0;
  GPUDevice.prototype.createBuffer = function (descriptor) {
    if (descriptor.size === limits.maxBufferSize) {
      wideAllocations.push([descriptor.label, !!descriptor.mappedAtCreation]);
    }
    if (descriptor.label === "Direct3D software color target staging") sharedAttachments++;
    if (descriptor.label === "Direct3D software pixel buffer arena") pixelArenas++;
    return createBuffer.call(this, descriptor);
  };
  let maps = 0;
  GPUBuffer.prototype.mapAsync = function (...args) {
    maps++;
    return mapAsync.apply(this, args);
  };
  try {
    await verify(limited, "verify_opaque_eight_uav_depth", () => maps);
    if (pixelArenas !== 0) throw Error("10-slot depth draw staged its raw UAVs");
    await verify(limited, "verify_opaque_color_depth_and_uavs", true, 64 << 10,
      () => maps, () => sharedAttachments);
    await verify(limited, "verify_d3d11_wide_raw_pixel_uavs", () => maps);
  } finally {
    GPUBuffer.prototype.mapAsync = mapAsync;
    GPUDevice.prototype.createBuffer = createBuffer;
    limited.free();
    gpu.destroy();
  }
  if (JSON.stringify(wideAllocations) !== '[["Direct3D zero-initialized buffer",false]]') {
    throw Error("Wide RAW UAV uploaded or allocated scratch: " + JSON.stringify(wideAllocations));
  }
}

async function verifySharedAttachmentsWithPagedPixelSrvs(setup, adapter) {
  const limits = {
    maxBufferSize: 256 << 20,
    maxStorageBufferBindingSize: 128 << 20,
    maxStorageBuffersPerShaderStage: 10,
  };
  if (Object.entries(limits).some(([name, value]) => adapter.limits[name] < value)) return;
  const requestDevice = GPUAdapter.prototype.requestDevice;
  let gpu;
  GPUAdapter.prototype.requestDevice = async function (options = {}) {
    gpu = await requestDevice.call(this, {
      ...options,
      requiredLimits: { ...options.requiredLimits, ...limits },
    });
    for (const [name, value] of Object.entries(limits)) {
      if (gpu.limits[name] !== value) throw Error(`expected ${name}=${value}, got ${gpu.limits[name]}`);
    }
    return gpu;
  };
  let limited;
  try {
    limited = await setup(document.createElement("canvas"));
  } finally {
    GPUAdapter.prototype.requestDevice = requestDevice;
  }
  let maps = 0, paged = 0, shared = 0, atomics = 0;
  const mapAsync = GPUBuffer.prototype.mapAsync;
  const createBuffer = GPUDevice.prototype.createBuffer;
  const createTexture = GPUDevice.prototype.createTexture;
  GPUBuffer.prototype.mapAsync = function (...args) {
    maps++;
    return mapAsync.apply(this, args);
  };
  GPUDevice.prototype.createBuffer = function (descriptor) {
    if (descriptor.label === "Direct3D software color target staging") shared++;
    if (descriptor.label === "Direct3D typed atomic UAV contents") atomics++;
    return createBuffer.call(this, descriptor);
  };
  GPUDevice.prototype.createTexture = function (descriptor) {
    if (descriptor.label === "Direct3D paged buffer SRVs") paged++;
    return createTexture.call(this, descriptor);
  };
  try {
    await verify(limited, "verify_opaque_shared_attachments_with_paged_pixel_srvs",
      true, () => maps, () => [paged, shared, atomics]);
  } finally {
    GPUBuffer.prototype.mapAsync = mapAsync;
    GPUDevice.prototype.createBuffer = createBuffer;
    GPUDevice.prototype.createTexture = createTexture;
    limited.free();
    gpu.destroy();
  }
}

async function verifyOrderedAtomicCompute(setup, adapter) {
  const limits = {
    maxBufferSize: 256 << 20,
    maxStorageBufferBindingSize: 128 << 20,
    maxStorageBuffersPerShaderStage: 8,
    maxStorageTexturesPerShaderStage: 4,
    maxUniformBuffersPerShaderStage: 12,
  };
  if (Object.entries(limits).some(([name, value]) => adapter.limits[name] < value)) return;
  const requestDevice = GPUAdapter.prototype.requestDevice;
  let gpu;
  GPUAdapter.prototype.requestDevice = async function (options = {}) {
    gpu = await requestDevice.call(this, {
      ...options, requiredLimits: { ...options.requiredLimits, ...limits },
    });
    for (const [name, value] of Object.entries(limits)) {
      if (gpu.limits[name] !== value) throw Error(`expected ${name}=${value}, got ${gpu.limits[name]}`);
    }
    return gpu;
  };
  let probe;
  try {
    probe = await setup(document.createElement("canvas"));
  } finally {
    GPUAdapter.prototype.requestDevice = requestDevice;
  }
  const mapAsync = GPUBuffer.prototype.mapAsync;
  const createShaderModule = GPUDevice.prototype.createShaderModule;
  const createBuffer = GPUDevice.prototype.createBuffer;
  const createTexture = GPUDevice.prototype.createTexture;
  let maps = 0, ordered = 0;
  const copyBufferToTexture = GPUCommandEncoder.prototype.copyBufferToTexture;
  const copyTextureToTexture = GPUCommandEncoder.prototype.copyTextureToTexture;
  const dispatchIndirect = GPUComputePassEncoder.prototype.dispatchWorkgroupsIndirect;
  let atomicWritebacks = 0, groupedShadows = 0, orderedIndirectRanges = 0;
  let groupedWritebacks = 0;
  const sizedAtomicBuffers = [];
  GPUBuffer.prototype.mapAsync = function (...args) {
    maps++;
    return mapAsync.apply(this, args);
  };
  GPUDevice.prototype.createShaderModule = function (desc) {
    if (desc.code.includes("cs_group_range") && desc.code.includes("texture_storage_2d<r32uint, read_write>")) ordered++;
    return createShaderModule.call(this, desc);
  };
  GPUDevice.prototype.createBuffer = function (desc) {
    if (desc.label === "Direct3D typed atomic UAV contents") sizedAtomicBuffers.push(desc.size);
    return createBuffer.call(this, desc);
  };
  GPUDevice.prototype.createTexture = function (descriptor) {
    if (descriptor.label === "Direct3D layered typed UAV" && descriptor.size.depthOrArrayLayers > 3)
      groupedShadows++;
    return createTexture.call(this, descriptor);
  };
  GPUCommandEncoder.prototype.copyBufferToTexture = function (source, ...rest) {
    if (source.buffer.label === "Direct3D typed atomic UAV contents") atomicWritebacks++;
    return copyBufferToTexture.call(this, source, ...rest);
  };
  GPUCommandEncoder.prototype.copyTextureToTexture = function (source, ...rest) {
    const { texture } = source;
    if (texture.label === "Direct3D layered typed UAV" && texture.depthOrArrayLayers > 3)
      groupedWritebacks++;
    return copyTextureToTexture.call(this, source, ...rest);
  };
  GPUComputePassEncoder.prototype.dispatchWorkgroupsIndirect = function (buffer, offset) {
    if (buffer.label === "Direct3D coherent dispatch ranges") orderedIndirectRanges++;
    return dispatchIndirect.call(this, buffer, offset);
  };
  try {
    await verify(probe, "verify_ordered_texture_atomics_compute", () => maps);
    if (ordered !== 2 || sizedAtomicBuffers.length !== 0)
      throw Error("Ordered texture dispatch did not run in a single owning workgroup");
    await verify(probe, "verify_mixed_ordered_texture_atomics", () => maps);
    if (ordered !== 3 || JSON.stringify(sizedAtomicBuffers) !== "[256]")
      throw Error("Mixed texture dispatch did not use its four texture slots and one small atomic buffer");
    const beforeReadOnly = atomicWritebacks;
    await verify(probe, "verify_typed_uav_binding_pressure", () => maps);
    if (JSON.stringify(sizedAtomicBuffers) !== "[256,256]")
      throw Error("Typed UAV pressure did not move one small texture into the buffer arena");
    if (atomicWritebacks !== beforeReadOnly)
      throw Error("Typed UAV pressure copied the read-only buffer arena back to its texture");
    for (const varyingExtent of [false, true]) {
      const beforeGroups = groupedShadows;
      const beforeRanges = orderedIndirectRanges;
      const beforeWritebacks = groupedWritebacks;
      await verify(probe, "verify_grouped_typed_uav_binding_pressure", () => maps, varyingExtent);
      if (groupedShadows === beforeGroups)
        throw Error("Oversized typed UAVs did not share a physical array binding");
      if (varyingExtent && orderedIndirectRanges <= beforeRanges + 1)
        throw Error("Padded typed UAVs did not run in multiple GPU-authored ranges");
      if (!varyingExtent && groupedWritebacks - beforeWritebacks !== 3)
        throw Error("Grouped typed UAV pressure wrote back read-only layers");
      if (JSON.stringify(sizedAtomicBuffers) !== "[256,256]")
        throw Error("Grouped typed UAV pressure allocated a storage buffer for an oversized texture");
    }
  } finally {
    GPUBuffer.prototype.mapAsync = mapAsync;
    GPUDevice.prototype.createShaderModule = createShaderModule;
    GPUDevice.prototype.createBuffer = createBuffer;
    GPUDevice.prototype.createTexture = createTexture;
    GPUCommandEncoder.prototype.copyBufferToTexture = copyBufferToTexture;
    GPUCommandEncoder.prototype.copyTextureToTexture = copyTextureToTexture;
    GPUComputePassEncoder.prototype.dispatchWorkgroupsIndirect = dispatchIndirect;
    probe.free();
    gpu.destroy();
  }
}

async function verifyRuntime(candidate, adapter, setup, timeGpu) {
  const tiledTier = candidate.tiled_resources_tier();
  for (const check of [
    "verify_programmable",
    "verify_depth",
    "verify_background_depth",
    "verify_texture_keys",
    "verify_packed",
    "verify_stages",
    "verify_stencil",
    "verify_pitch",
    "verify_d3d9_shared_texture",
    "verify_d3d9_scaled_copy",
    "verify_d3d9_mono_texture",
    "verify_d3d9_depth_planes",
    "verify_d3d9_blend_stencil",
    "verify_multisample_rendering",
    "verify_polygon_fill",
    "verify_clipped_point_and_mrt_clear",
    "verify_d3d9_depth_bias",
    "verify_d3d9_sampler_borders",
    "verify_vertex_blending",
    "verify_process_readback",
    "verify_conditional_shader_outputs",
    "verify_native_copy",
    "verify_cull",
    "verify_dirty_upload",
    "verify_cache_limits",
  ]) {
    try {
      await candidate[check]();
    } catch (cause) {
      throw Error(check + " failed: " + cause);
    }
  }
  const presentation = await verifyDxgiD3d11(candidate);
  await verifyDxgiMedia(candidate);
  await verifyDxgiWaitable(candidate);
  const dxgiMapAsync = GPUBuffer.prototype.mapAsync;
  let dxgiMaps = 0;
  GPUBuffer.prototype.mapAsync = function (...args) {
    dxgiMaps++;
    return dxgiMapAsync.apply(this, args);
  };
  try {
    await verify(candidate, "verify_dxgi_keyed_mutex", () => dxgiMaps);
  } finally {
    GPUBuffer.prototype.mapAsync = dxgiMapAsync;
  }
  if (dxgiMaps !== 1) throw Error("DXGI keyed mutex fixture expected just the explicit result map");
  GPUBuffer.prototype.mapAsync = function (...args) {
    dxgiMaps++;
    return dxgiMapAsync.apply(this, args);
  };
  try {
    await verify(candidate, "verify_dxgi_output_copy", () => dxgiMaps);
  } finally {
    GPUBuffer.prototype.mapAsync = dxgiMapAsync;
  }
  if (dxgiMaps !== 2) throw Error("DXGI output copy fixture expected just the explicit result map");
  GPUBuffer.prototype.mapAsync = function (...args) {
    dxgiMaps++;
    return dxgiMapAsync.apply(this, args);
  };
  try {
    await verify(candidate, "verify_dxgi_desktop_duplication", () => dxgiMaps);
  } finally {
    GPUBuffer.prototype.mapAsync = dxgiMapAsync;
  }
  if (dxgiMaps !== 3) throw Error("DXGI desktop duplication expected just the explicit staging map");
  const flipCanvas = document.createElement("canvas");
  flipCanvas.width = 4;
  flipCanvas.height = 2;
  const flipCapture = new OffscreenCanvas(4, 2).getContext("2d");
  const flipFrames = [
    [10, 20, 30, 40, 50, 60, 70, 80],
    [10, 10, 217, 30, 193, 50, 60, 70],
    [10, 10, 217, 30, 193, 50, 60, 151],
    [10, 10, 217, 30, 193, 193, 241, 151],
  ];
  let observedFlips = 0;
  GPUBuffer.prototype.mapAsync = function (...args) {
    dxgiMaps++;
    return dxgiMapAsync.apply(this, args);
  };
  try {
    await verify(candidate, "verify_dxgi_flip_present1", flipCanvas, (frame) => {
      flipCapture.drawImage(flipCanvas, 0, 0);
      const pixels = flipCapture.getImageData(0, 0, 4, 2).data;
      const reds = flipFrames[frame];
      if (pixels.some((value, index) => value !== [reds[index >> 2], 0, 0, 255][index % 4])) {
        throw Error(`DXGI flip frame ${frame} had incorrect scroll/dirty pixels ${pixels}`);
      }
      observedFlips++;
    }, () => dxgiMaps);
  } finally {
    GPUBuffer.prototype.mapAsync = dxgiMapAsync;
  }
  if (observedFlips !== flipFrames.length || dxgiMaps !== 3) {
    throw Error("DXGI flip fixture missed the frame or performed a readback");
  }
  await verify(candidate, "verify_dxgi_reclaim_typed_image");
  const spanning = document.createElement("canvas");
  spanning.width = 4;
  spanning.height = 2;
  const spanningResult = new OffscreenCanvas(4, 2).getContext("2d");
  const beforeSpanningMaps = dxgiMaps;
  GPUBuffer.prototype.mapAsync = function (...args) {
    dxgiMaps++;
    return dxgiMapAsync.apply(this, args);
  };
  try {
    await verify(candidate, "verify_dxgi_spanning_window", spanning, () => {
      spanningResult.drawImage(spanning, 0, 0);
      const bytes = spanningResult.getImageData(0, 0, 4, 2).data;
      if (bytes.some((byte, i) => byte !== [i % 16 < 8 ? 255 : 0, 0, 0, 255][i % 4])) {
        throw Error(`DXGI spanning flip exposed another monitor's pixels: ${bytes}`);
      }
    }, () => dxgiMaps);
  } finally {
    GPUBuffer.prototype.mapAsync = dxgiMapAsync;
  }
  const spanningMaps = dxgiMaps - beforeSpanningMaps;
  // The visible, masked, and replacement outputs each use one explicit staging map.
  if (spanningMaps !== 3) {
    throw Error(`DXGI spanning flip expected 3 explicit capture staging maps, observed ${spanningMaps}`);
  }
  await verifyModernD3d11(candidate);
  const displayCanvas = document.createElement("canvas");
  displayCanvas.width = 2;
  displayCanvas.height = 2;
  const displayCapture = new OffscreenCanvas(2, 2).getContext("2d");
  const displayColors = [
    [0, 128, 255, 255], [255, 0, 128, 255],
    [137, 188, 255, 255], [61, 128, 167, 255],
    [0, 188, 255, 255], [0, 128, 255, 255],
    [0, 188, 255, 255], [0, 128, 255, 255],
  ];
  let displayFrames = 0;
  await verify(candidate, "verify_dxgi_display_formats", displayCanvas, () => {
    displayCapture.drawImage(displayCanvas, 0, 0);
    const actual = Array.from(displayCapture.getImageData(0, 0, 1, 1).data);
    const expected = displayColors[displayFrames++];
    if (actual.some((channel, index) => channel !== expected[index]))
      throw Error(`DXGI display frame ${displayFrames}: ${actual} expected ${expected}`);
  });
  if (displayFrames !== displayColors.length) throw Error(`DXGI display captured ${displayFrames} frames`);
  await verify(candidate, "verify_modern_constant_slots");
  await verify(candidate, "verify_modern_instance_steps", false);
  await verify(candidate, "verify_software_msaa");
  if (tiledTier >= 2) await verify(candidate, "verify_tiled_attachments");
  if (tiledTier >= 3) await verify(candidate, "verify_tiled_texture_uav_aliases");
  await verify(candidate, "verify_d3d11_forced_sampling_and_logic");
  await verify(candidate, "verify_d3d11_opaque_vertex_uav");
  await verify(candidate, "verify_d3d11_ordered_attachment_layers");
  await verify(candidate, "verify_d3d11_extended_uav_slots", false);
  await verify(candidate, "verify_d3d11_wide_typed_uavs", false, true);
  await verifyPackedTypedUavLoads(setup);
  await verifySpatialTypedUavAtlas(setup);
  await verifyMultibankUavs(setup);
  await verifyCountedUavBindings(candidate);
  await verify(candidate, "verify_d3d11_linked_shader_tables");
  await verify(candidate, "verify_d3d11_uniform_shader_indices");
  await verify(candidate, "verify_d3d11_resource_lod");
  if (tiledTier >= 2) await verify(candidate, "verify_tiled_texture_sampling");
  await verify(candidate, "verify_sampled_texture_atlas");
  await verify(candidate, "verify_d3d11_vertex_capture_bindings");
  await verify(candidate, "verify_d3d11_all_capture_srvs");
  await verify(candidate, "verify_modern_depth_views");
  await verify(candidate, "verify_d3d11_mip_generation");
  await verify(candidate, "verify_d3d11_color_casts");
  await verify(candidate, "verify_modern_color_msaa_arrays");
  await verify(candidate, "verify_modern_native_sample_slabs");
  await verify(candidate, "verify_modern_sample_patterns");
  await verify(candidate, "verify_d3d11_compute");
  await verify(candidate, "verify_d3d11_compute_statistics");
  await verify(candidate, "verify_d3d11_draw_statistics");
  await verify(candidate, "verify_d3d11_primitive_ids");
  await verify(candidate, "verify_d3d11_compute_textures");
  await verify(candidate, "verify_d3d11_compute_full_texture_file");
  const d3d10Canvas = document.createElement("canvas");
  d3d10Canvas.width = d3d10Canvas.height = 4;
  await verify(candidate, "verify_d3d10_guest", d3d10Canvas);
  await verify(candidate, "verify_d3d11_level_11_creation");
  await verify(candidate, "verify_d3d11_level_11_1_creation");
  await verify(candidate, "verify_d3d11_mapped_texture");
  if (tiledTier >= 3) await verify(candidate, "verify_d3d11_tiled_guest");
  await verify(candidate, "verify_d3d11_shared_video_planes");
  const { verifyWebCodecs } = await import("./webcodecs.mjs");
  const webCodecs = await verifyWebCodecs(candidate, verifyCanvasRange);
  await verifyLimitedD3d11FeatureLevels(setup);
  await verify(candidate, "verify_d3d11_compute_multisample_planes");
  await verify(candidate, "verify_d3d11_typed_texture_uav");
  await verify(candidate, "verify_d3d11_layered_uav");
  await verify(candidate, "verify_d3d11_typed_uav_atomics");
  await verify(candidate, "verify_d3d11_float_uav_exchange");
  await verify(candidate, "verify_d3d11_coherent_compute");
  await verify(candidate, "verify_d3d11_ordinary_subroutines");
  await verify(candidate, "verify_d3d11_compute_buffer_srvs");
  let tiledBufferMaps = 0;
  GPUBuffer.prototype.mapAsync = function (...args) {
    tiledBufferMaps++;
    return dxgiMapAsync.apply(this, args);
  };
  try {
    if (tiledTier >= 2) await verify(candidate, "verify_tiled_buffer_reads", () => tiledBufferMaps);
  } finally {
    GPUBuffer.prototype.mapAsync = dxgiMapAsync;
  }
  const computeBindingLimits = {
    maxStorageBuffersPerShaderStage: 10,
    maxUniformBuffersPerShaderStage: 12,
    maxSampledTexturesPerShaderStage: 16,
  };
  if (Object.entries(computeBindingLimits).every(([name, count]) => adapter.limits[name] >= count)) {
    const requestDevice = GPUAdapter.prototype.requestDevice;
    GPUAdapter.prototype.requestDevice = async function (descriptor) {
      const requiredLimits = { ...descriptor.requiredLimits, ...computeBindingLimits };
      const device = await requestDevice.call(this, { ...descriptor, requiredLimits });
      for (const [name, expected] of Object.entries(computeBindingLimits)) {
        if (device.limits[name] !== expected) {
          throw Error(`D3D11 compute binding test requires ${name}=${expected}, got ${device.limits[name]}`);
        }
      }
      return device;
    };
    let limited;
    try {
      limited = await setup(document.createElement("canvas"));
    } finally {
      GPUAdapter.prototype.requestDevice = requestDevice;
    }
    try {
      await verify(limited, "verify_d3d11_compute_combined_bindings");
      await verifyTypedUavMetadata(limited);
      await verify(limited, "verify_sampled_texture_atlas");
    } finally {
      limited.free();
    }
  }
  const nativeStores = await verify(candidate, "verify_d3d11_native_normalized_uav_stores");
  if (nativeStores !== 3) throw Error("D3D11 normalized UAV storage roles: " + nativeStores);
  await verify(candidate, "verify_d3d11_typed_uav_store_matrix");
  await verify(candidate, "verify_d3d11_compact_packed_uav");
  await verify(candidate, "verify_d3d11_texture_uav_clears");
  await verifyLimitedAtomicPaging(setup);
  await verify(candidate, "verify_d3d11_fenced_pixel_uav");


  await verify(candidate, "verify_d3d11_uav_counters");
  let offsetBuffers = 0;
  const createOffsetBuffer = GPUDevice.prototype.createBuffer;
  GPUDevice.prototype.createBuffer = function (descriptor) {
    if (descriptor.label === "Direct3D indirect draw system offsets") offsetBuffers++;
    return createOffsetBuffer.call(this, descriptor);
  };
  try {
    await verify(candidate, "verify_modern_indirect_draw", () => offsetBuffers);
  } finally {
    GPUDevice.prototype.createBuffer = createOffsetBuffer;
  }
  await verify(candidate, "verify_opaque_indexed_missing_vertex_elements");
  await verify(candidate, "verify_modern_outputs");
  await verify(candidate, "verify_modern_buffer_targets");
  const attachmentBudget = 64;
  if (adapter.limits.maxColorAttachmentBytesPerSample > attachmentBudget) {
    const requestDevice = GPUAdapter.prototype.requestDevice;
    GPUAdapter.prototype.requestDevice = function (descriptor) {
      const requiredLimits = {
        ...descriptor.requiredLimits,
        maxColorAttachmentBytesPerSample: attachmentBudget,
      };
      return requestDevice.call(this, { ...descriptor, requiredLimits });
    };
    let limited;
    try {
      limited = await setup(document.createElement("canvas"));
    } finally {
      GPUAdapter.prototype.requestDevice = requestDevice;
    }
    try {
      await verify(limited, "verify_modern_buffer_targets");
    } finally {
      limited.free();
    }
  }
  await verify(candidate, "verify_d3d11_centroid_helper_lanes");
  let geometrySubmissions = 0;
  const submit = GPUQueue.prototype.submit;
  GPUQueue.prototype.submit = function (commands) {
    geometrySubmissions++;
    return submit.call(this, commands);
  };
  try {
    await verify(candidate, "verify_modern_geometry", () => geometrySubmissions);
    await verify(candidate, "verify_geometry_gpu_indirect", () => geometrySubmissions);
    await verify(candidate, "verify_gpu_indexed_stream_output");
    await verify(candidate, "verify_gpu_geometry_stream_constants");
    await verify(candidate, "verify_gpu_geometry_sampled_stream_output");
    let allocations = 0;
    const createBuffer = GPUDevice.prototype.createBuffer;
    GPUDevice.prototype.createBuffer = function (descriptor) {
      if (descriptor.label === "Direct3D tessellation work arguments") allocations++;
      return createBuffer.call(this, descriptor);
    };
    try {
      await verify(candidate, "verify_modern_tessellation", () => allocations);
      await verify(candidate, "verify_cold_gpu_indirect_tessellation");
      await verify(candidate, "verify_opaque_tessellation_statistics");
    } finally {
      GPUDevice.prototype.createBuffer = createBuffer;
    }
  } finally {
    GPUQueue.prototype.submit = submit;
  }
  let queryReads = 0;
  let mapRequests = 0;
  const mapAsync = GPUBuffer.prototype.mapAsync;
  GPUBuffer.prototype.mapAsync = function (...args) {
    mapRequests++;
    if (this.label === "Direct3D query readback") queryReads++;
    return mapAsync.apply(this, args);
  };
  try {
    const setBindGroup = GPUComputePassEncoder.prototype.setBindGroup;
    const dispatchIndirect = GPUComputePassEncoder.prototype.dispatchWorkgroupsIndirect;
    const offsets = [];
    const submittedRanges = [];
    let gpuRanges;
    let lastSubmit;
    GPUComputePassEncoder.prototype.setBindGroup = function (...args) {
      if (args[0] === 0 && args[2] && args[4] === 1) offsets.push(args[2][0]);
      return setBindGroup.apply(this, args);
    };
    GPUComputePassEncoder.prototype.dispatchWorkgroupsIndirect = function (buffer, offset) {
      if (buffer.label === "Direct3D coherent dispatch ranges") gpuRanges++;
      return dispatchIndirect.call(this, buffer, offset);
    };
    GPUQueue.prototype.submit = function (...args) {
      if (gpuRanges > lastSubmit) submittedRanges.push(gpuRanges - lastSubmit);
      lastSubmit = gpuRanges;
      return submit.apply(this, args);
    };
    try {
      for (const mode of [0, 1, 2]) {
        offsets.length = 0;
        submittedRanges.length = 0;
        gpuRanges = 0;
        lastSubmit = 0;
        await verify(candidate, "verify_d3d11_coherent_compute_ranges", mode, 9, () => mapRequests);
        if (offsets.length < 2 || offsets[0] !== 0 || offsets.some((offset, i) => i && offset <= offsets[i - 1]))
          throw Error(`Ordered dispatch did not advance its GPU range: ${offsets}`);
        if (mode === 2 ? gpuRanges !== offsets.length : gpuRanges !== 0)
          throw Error(`Dispatch mode ${mode} encoded ${gpuRanges} GPU-controlled ordered ranges`);
        if (mode === 2 && (lastSubmit !== gpuRanges || submittedRanges.some(count => count > 4)))
          throw Error(`Opaque ordered ranges used invalid submission sizes: ${submittedRanges}`);
      }
    } finally {
      GPUComputePassEncoder.prototype.setBindGroup = setBindGroup;
      GPUComputePassEncoder.prototype.dispatchWorkgroupsIndirect = dispatchIndirect;
      GPUQueue.prototype.submit = submit;
    }
    await verify(candidate, "verify_d3d11_coherent_compute_ranges", 3, 1, () => mapRequests);
    await verify(candidate, "verify_d3d11_occlusion", () => mapRequests);
    await verify(candidate, "verify_d3d11_clip_distances", () => mapRequests);
    await verifyFactorTwo(candidate, () => mapRequests);
    await verify(candidate, "verify_opaque_tessellation_depth_only", () => mapRequests);
    for (const extent of [8, 131]) {
      await verify(candidate, "verify_opaque_indexed_tessellation", () => mapRequests, extent);
    }
    const maps = () => mapRequests;
    await verify(candidate, "verify_opaque_passthrough_adjacency", maps);
    for (const tessellated of [false, true]) {
      for (const attributes of [false, true]) {
        await verify(candidate, "verify_gpu_geometry_resident_raster", attributes, tessellated, false, false, maps);
      }
      for (const captureOnly of [true, false]) {
        await verify(candidate, "verify_gpu_geometry_resident_raster", false, tessellated, true, captureOnly, maps);
        await verify(candidate, "verify_gpu_geometry_resident_raster", true, tessellated, true, captureOnly, maps);
      }
    }
    for (const tessellated of [false, true]) {
      await verify(candidate, "verify_gpu_geometry_raster_stream", tessellated);
      for (const packed of [false, true]) {
        for (const capture of [false, true]) {
          await verify(candidate, "verify_gpu_geometry_buffer_srvs", packed, tessellated, capture);
        }
      }
    }
    await verify(candidate, "verify_opaque_buffer_render_targets", () => mapRequests);
    await verify(candidate, "verify_d3d11_pixel_uav", () => mapRequests);
    await verify(candidate, "verify_opaque_layered_pixel_fences", () => mapRequests);
    await verify(candidate, "verify_stream_output_overflow_append", () => mapRequests);
    await verify(candidate, "verify_timestamp_queries", () => queryReads);
    await verify(candidate, "verify_d3d11_timestamps", () => queryReads);
    await verify(candidate, "verify_d3d11_predication", () => queryReads);
    if (tiledTier >= 2) {
      await verify(candidate, "verify_tiled_buffer_render_targets", () => mapRequests);
      await verify(candidate, "verify_tiled_buffer_uav_aliases", () => mapRequests);
    }
    let autoSubmissions = 0;
    let autoBufferBytes = 0;
    const submitAuto = GPUQueue.prototype.submit;
    const createAutoBuffer = GPUDevice.prototype.createBuffer;
    GPUQueue.prototype.submit = function (...args) {
      autoSubmissions++;
      return submitAuto.apply(this, args);
    };
    GPUDevice.prototype.createBuffer = function (descriptor) {
      autoBufferBytes += descriptor.size;
      return createAutoBuffer.call(this, descriptor);
    };
    try {
      await verify(candidate, "verify_draw_auto_resident_geometry", () => [autoSubmissions, autoBufferBytes, mapRequests]);
    } finally {
      GPUQueue.prototype.submit = submitAuto;
      GPUDevice.prototype.createBuffer = createAutoBuffer;
    }
    const drawAuto = await setup(document.createElement("canvas"));
    try {
      if (await verifyD3d10DrawAuto(drawAuto) !== 3) throw Error("D3D10 DrawAuto requires both admitted D3D10 profiles");
    } finally {
      drawAuto.free();
    }
    await verify(candidate, "verify_null_geometry_stream_output", () => mapRequests);
    await verify(candidate, "verify_opaque_null_patch_stream_output", () => mapRequests);
    await verify(candidate, "verify_opaque_wide_stream_output", () => mapRequests);
    await verify(candidate, "verify_opaque_null_tessellation_stream_output", () => mapRequests);
    const bindingLimit = 128 * 1024 * 1024;
    if (adapter.limits.maxStorageBufferBindingSize >= bindingLimit
        && adapter.limits.maxBufferSize >= 132 * 1024 * 1024) {
      const requestDevice = GPUAdapter.prototype.requestDevice;
      GPUAdapter.prototype.requestDevice = function (descriptor) {
        return requestDevice.call(this, {
          ...descriptor,
          requiredLimits: { ...descriptor.requiredLimits, maxStorageBufferBindingSize: bindingLimit },
        });
      };
      let limited;
      try {
        limited = await setup(document.createElement("canvas"));
      } finally {
        GPUAdapter.prototype.requestDevice = requestDevice;
      }
      let outputPages = 0;
      let indexPages = 0;
      const createTexture = GPUDevice.prototype.createTexture;
      GPUDevice.prototype.createTexture = function (descriptor) {
        if (descriptor.label === "Direct3D paged stream output") outputPages++;
        if (descriptor.label === "Direct3D paged raw vertex inputs") indexPages++;
        return createTexture.call(this, descriptor);
      };
      try {
        await verify(limited, "verify_opaque_paged_stream_output", () => mapRequests, () => outputPages);
        await verify(limited, "verify_opaque_paged_stream_output_indices", () => mapRequests, () => indexPages);
      } finally {
        GPUDevice.prototype.createTexture = createTexture;
        limited.free();
      }
    }
    await verify(candidate, "verify_opaque_geometry_patches", () => mapRequests);
    for (const gpuPacket of [false, true]) {
      await verify(candidate, "verify_d3d11_geometry_multi_streams", gpuPacket, () => mapRequests);
    }
  } finally {
    GPUBuffer.prototype.mapAsync = mapAsync;
  }
  await verify(candidate, "verify_d3d11_stream_output");
  await verify(candidate, "verify_d3d11_adjacency");
  await verify(candidate, "verify_d3d11_stream_output_queries");
  await verify(candidate, "verify_d3d11_extended_stage_constants");
  await verify(candidate, "verify_d3d11_preraster_texture_uavs");
  await verify(candidate, "verify_d3d11_extended_stage_textures");
  await verify(candidate, "verify_d3d11_null_input");
  await verify(candidate, "verify_d3d11_vertex_bounds");
  const wide = document.createElement("canvas");
  wide.width = wide.height = 4;
  let wideFrames = 0;
  await candidate.verify_wide_d3d11(wide, () => {
    // Capture each frame into a fresh readback surface. A transparent frame
    // must not inherit any pixels from the preceding presentation.
    const context = new OffscreenCanvas(4, 4).getContext("2d", { willReadFrequently: true });
    context.drawImage(wide, 0, 0);
    const data = context.getImageData(0, 0, 4, 4).data;
    const expected = [wideFrames >= 4 || wideFrames % 2 === 0 ? 128 : 223, 128, 64, 255];
    if (data.some((value, i) => value !== expected[i % 4]))
      throw Error(`D3D11 ${wideFrames < 4 ? 16 : 32}-stream frame ${wideFrames} pixels differ: ${data}`);
    wideFrames++;
  });
  if (wideFrames !== 8) throw Error("D3D11 32-stream draws missed a frame");
  const drawUploads = await measureDrawUploads(candidate);
  const keyedFlipBlitGpuMs = await timeGpu(
    () => candidate.verify_flips(),
    "DirectDraw source-key blit",
  );
  for (const nativeKey of [false, true]) {
    const expected = await candidate.overlay_pixels(nativeKey);
    const copy = document.createElement("canvas");
    copy.width = copy.height = 64;
    const ctx = copy.getContext("2d", { willReadFrequently: true });
    ctx.drawImage(document.querySelector("#ring"), 0, 0);
    const shown = ctx.getImageData(0, 0, 64, 64).data;
    const i = shown.findIndex((v, i) => v !== expected[i]);
    if (i !== -1)
      throw Error(
        "overlay/gamma mismatch at " +
          i +
          ": " +
          shown[i] +
          " vs " +
          expected[i],
      );
  }
  return { drawUploads, keyedFlipBlitGpuMs, webCodecs, presentation };
}

async function run() {
  const { default: init, setup, setup_loss_probe, software_raster_cases, software_output_cases, software_color_cases, software_fragment_source, tessellation_mesh_sources, tessellation_shader_sources } = await import(
    "./generated/browser_fixture.js"
  );
  await init();
  const code = await (await fetch("fixed.wgsl")).text();
  const adapter = await navigator.gpu?.requestAdapter();
  if (!adapter) throw Error("no WebGPU adapter");
  // Keep cold runs comparable across revisions. The standard profile still runs all probes.
  const pairedOnly = new URLSearchParams(location.search).get("profile") === "paired";
  if (!pairedOnly) {
    await verifySoftwareRaster(
      software_raster_cases(), software_output_cases(), software_color_cases(), software_fragment_source(),
    );
    await verifyTessellationShaders(tessellation_shader_sources());
    await verifyFixedTessellation(tessellation_mesh_sources());
    await verifyRendererLoss(setup_loss_probe);
  }
  const timeGpu = gpuTimers();
  const request = GPUAdapter.prototype.requestDevice;
  let grant, candidate;
  GPUAdapter.prototype.requestDevice = async function (options = {}) {
    const device = await request.call(this, options);
    const limits = {};
    for (const name in device.limits)
      if (typeof device.limits[name] === "number") limits[name] = device.limits[name];
    grant = {
      request: {requiredFeatures: Array.from(options.requiredFeatures ?? []),
                requiredLimits: {...options.requiredLimits}},
      features: [...device.features].sort(), limits,
    };
    return device;
  };
  try {
    candidate = await setup(document.querySelector("#ring"));
  } finally {
    GPUAdapter.prototype.requestDevice = request;
  }
  if (!grant) throw Error("Missing device grant for the reference");
  const d3d11Limits = candidate.modern_d3d11_limits();
  const { drawUploads, keyedFlipBlitGpuMs, webCodecs, presentation } = pairedOnly
    ? {}
    : await verifyRuntime(candidate, adapter, setup, timeGpu);
  const baseline = await reference(
    adapter,
    code,
    document.querySelector("#raw"),
    grant,
  );
  const check = async (ordered) => {
    for (const p of [candidate, baseline]) {
      p.frame(ordered);
      p.submit();
      await p.wait();
    }
    const [a, b] = await Promise.all([candidate.pixels(), baseline.pixels()]);
    for (let p = 0; p < a.length; p++)
      if (a[p] !== b[p])
        throw Error(
          "output mismatches at byte " +
            p +
            " candidate " +
            a[p] +
            " baseline " +
            b[p],
        );
    const pixel = (x, y) =>
      [...a.slice((y * 64 + x) * 4, (y * 64 + x) * 4 + 4)].join();
    if (
      pixel(1, 1) !== "255,0,255,255" ||
      pixel(63, 63) !== "0,0,0,255" ||
      pixel(1, 31) !== (ordered ? "255,0,0,255" : "255,0,255,255")
    )
      throw Error("unexpected triangle or background");
    candidate.present();
    baseline.present();
    const copy = document.createElement("canvas");
    copy.width = copy.height = 64;
    const ctx = copy.getContext("2d", { willReadFrequently: true });
    for (const surface of document.querySelectorAll("canvas")) {
      ctx.drawImage(surface, 0, 0);
      for (const [x, y] of [
        [1, 1],
        [63, 63],
        [1, 31],
      ]) {
        const rgba = ctx.getImageData(x, y, 1, 1).data;
        if ([rgba[2], rgba[1], rgba[0], rgba[3]].join() !== pixel(x, y))
          throw Error("canvas pixel mismatch: " + [x, y, ...rgba]);
      }
    }
    await verify(candidate, "verify_copy");
    return [...new Uint8Array(await crypto.subtle.digest("SHA-256", a))]
      .map((n) => n.toString(16).padStart(2, "0"))
      .join("");
  };
  const params = new URLSearchParams(location.search),
    warm = Number(params.get("warm") || 120),
    samples = Number(params.get("samples") || 600);
  const scenarios = [];
  for (const ordered of [false, true]) {
    const hash = await check(ordered);
    for (const present of [false, true]) {
      const counterNames = [
        "drawBatchSubmissions",
        "drawRenderPasses",
        "drawCalls",
        "surfaceUploads",
        "surfaceUploadBytes",
        "readbacks",
        "geometryUploadBytes",
      ];
      const pair = {
        paths: [baseline, candidate],
        warm,
        samples,
        counterNames,
        frame: (p) => p.frame(ordered),
        submit: (p) => {
          p.submit();
          if (present) p.present();
        },
      };
      const { rows: runs, stats } = await pairedFrames(pair);
      const passes = samples * (ordered ? 2 : 1);
      if (
        stats.drawCalls !== samples * 100 ||
        stats.drawRenderPasses !== passes ||
        stats.drawBatchSubmissions !== passes ||
        stats.readbacks !== 0
      )
        throw Error("unexpected measured counters " + JSON.stringify(stats));
      const gpu = await pairedGpu(
        pair,
        adapter.features.has("timestamp-query") ? timeGpu : null,
      );
      scenarios.push({
        ordered,
        present,
        hash,
        stats,
        baseline: runs[0],
        ringdx: runs[1],
        gpu,
      });
    }
  }
  if (!pairedOnly) {
    await verifyWideRawPixelUavs(setup, adapter);
    await verifySharedAttachmentsWithPagedPixelSrvs(setup, adapter);
    await verifyOrderedAtomicCompute(setup, adapter);
  }
  if ([...errors, ...baseline.errors].length)
    throw Error([...errors, ...baseline.errors].join("\n"));
  const { vendor, architecture, device, description } = adapter.info;
  return {
    browser: navigator.userAgent,
    adapter: { vendor, architecture, device, description },
    grant,
    features: baseline.features,
    limits: baseline.limits,
    modernD3d11Limits: Object.fromEntries(
      ["texture2D", "texture3D", "textureArrayLayers", "vertexStreams", "renderTargets", "bufferBytes"]
        .map((name, index) => [name, d3d11Limits[index]]),
    ),
    warm,
    samples,
    timingFields: [
      "frameCallMs",
      "submitAndPresentCallMs",
      "queueCompletionMs",
      "frameThroughQueueCompletionMs",
      "cpuThroughSubmitMs",
    ],
    keyedFlipBlitGpuMs,
    webCodecs,
    presentation,
    drawUploads,
    gpuTiming: "sumOfRenderPassDurationsMs",
    scenarios,
  };
}
try {
  const data = await run();
  await fetch("result", { method: "POST", body: JSON.stringify({ data }) });
} catch (error) {
  await fetch("result", {
    method: "POST",
    body: JSON.stringify({ error: String(error), stack: error?.stack, errors }),
  });
}
