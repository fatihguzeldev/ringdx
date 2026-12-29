import init, { setup } from "./generated/browser_fixture.js";
import { gpuTimers } from "./gpu-time.mjs";

// Keep the query resolve and its readback out of the ordinary run.
// Only the measured full-frame passes contribute timestamps.
async function timeFullPasses(timed, probe, canvas, warm, samples) {
  let active = false;
  const trace = { traceFrame: () => active ? 0 : null };
  const duration = await timed(() =>
    probe.measure_dxgi_history(canvas, 3, warm, samples, measuring => {
      active = measuring;
      return performance.now();
    }), null, trace);
  if (duration === null) return null;
  if (trace.passes.length !== samples || trace.passes.some(p => p.kind !== "render"))
    throw Error("expected one full-frame render pass per present");
  return trace.passes.map(p => p.end - p.start);
}

// Count observable JS Promise construction and chaining only during the
// synchronous acquire. The surrounding async workload intentionally waits.
async function recordHandoff(probe, samples) {
  const original = globalThis.Promise;
  const then = original.prototype.then;
  let armed = false, calls = 0, promises = 0;
  globalThis.Promise = new Proxy(original, {
    construct(target, args, derived) {
      if (armed) promises++;
      return Reflect.construct(target, args, derived);
    },
  });
  original.prototype.then = function (...args) {
    if (armed) promises++;
    return then.apply(this, args);
  };
  try {
    armed = true;
    Promise.resolve().then(() => {});
    if (promises !== 2) throw Error("missed Promise controls");
    armed = false;
    promises = 0;
    const values = await probe.measure_keyed_handoff(samples, () => performance.now(), active => {
      if (armed === active) throw Error("unbalanced observation");
      armed = active;
      if (active) calls++;
    });
    if (armed || calls !== samples + 1 || promises !== 0)
      throw Error(`observed ${promises} Promise operations across ${calls} acquisitions`);
    return { values, calls, promises };
  } finally {
    original.prototype.then = then;
    globalThis.Promise = original;
  }
}

async function recordHistory(probe, canvas, kind, warm, samples) {
  const operations = [
    [GPUDevice.prototype, "createTexture", "textureAllocations"],
    [GPUCommandEncoder.prototype, "beginRenderPass", "renderPasses"],
    [GPUBuffer.prototype, "mapAsync", "mapRequests"],
  ];
  let measuring = false;
  const counters = {};
  const restore = operations.map(([owner, method, counter]) => {
    const original = owner[method];
    counters[counter] = 0;
    owner[method] = function (...args) {
      if (measuring) counters[counter]++;
      return original.apply(this, args);
    };
    return () => { owner[method] = original; };
  });
  try {
    const rows = await probe.measure_dxgi_history(canvas, kind, warm, samples, active => {
      measuring = active;
      return performance.now();
    });
    if (counters.mapRequests) throw Error("DXGI history issued a GPU map");
    return { rows, counters };
  } finally {
    for (const undo of restore) undo();
  }
}

async function recordOffers(probe, count, samples) {
  // Measure the logical GPU payload of actual allocations. The sole copy
  // destination stays resident while each offered set is discarded.
  const create = GPUDevice.prototype.createTexture;
  let live = 0, peak = 0, allocations = 0, releasedSets = 0, copyBytes = 0;
  GPUDevice.prototype.createTexture = function (descriptor) {
    const texture = create.call(this, descriptor);
    if (!["bgra8unorm", "rgba8unorm"].includes(texture.format) ||
        texture.mipLevelCount !== 1 || texture.sampleCount !== 1)
      throw Error(`unexpected texture in offer workload: ${texture.format}`);
    const bytes = texture.width * texture.height * texture.depthOrArrayLayers * 4;
    if (allocations === 0) copyBytes = bytes;
    if (bytes !== copyBytes) throw Error("unexpected offer backing size");
    allocations++;
    live += bytes;
    peak = Math.max(peak, live);
    return texture;
  };
  try {
    const rows = await probe.measure_offers(count, samples, () => performance.now(), freed => {
      // Rust checks the corresponding drop in renderer-resident image count.
      live -= freed;
      releasedSets++;
      if (live !== copyBytes || !copyBytes)
        throw Error(`offer batch retained ${live} bytes after freeing ${freed}`);
    });
    if (releasedSets !== samples + 1 || peak !== (count + 1) * copyBytes)
      throw Error(`unexpected offer peak ${peak} across ${releasedSets} sets`);
    return {
      name: `offer-${count}`,
      timingFields: ["offerMs", "discardMs", "reclaimMs", "discardedBytes", "reloadBytes"],
      ringdx: Array.from({ length: samples }, (_, i) => Array.from(rows.slice(5 * i, 5 * i + 5))),
      stats: {
        resources: count, liveTextureBytes: peak - copyBytes, peakIncludingCopyTargetBytes: peak,
        textureAllocations: allocations, discardedSets: releasedSets, internalReadbacks: 0,
      },
    };
  } finally {
    GPUDevice.prototype.createTexture = create;
  }
}

async function recordWaitable(probe, refreshHz, latency, warm, samples) {
  const canvas = document.createElement("canvas");
  canvas.width = 640;
  canvas.height = 480;
  const frameBytes = canvas.width * canvas.height * 4;
  const rows = Array.from({ length: warm + samples }, () => ({}));
  const accepted = [];
  const drained = Promise.withResolvers();
  const nativeAnimationFrame = window.requestAnimationFrame;
  const createEncoder = GPUDevice.prototype.createCommandEncoder;
  const submittedWorkDone = GPUQueue.prototype.onSubmittedWorkDone;
  const mapAsync = GPUBuffer.prototype.mapAsync;
  let virtualTime = 0;
  let tick = 0;
  let lastRefresh;
  let browserInterval;
  let handingOff = false;
  let outstanding = 0;
  let retired = 0;
  let maps = 0;
  const time = () => refreshHz === null ? performance.now() : virtualTime;

  window.requestAnimationFrame = function (callback) {
    return nativeAnimationFrame.call(this, (timestamp) => {
      if (lastRefresh !== undefined) browserInterval = timestamp - lastRefresh;
      lastRefresh = timestamp;
      if (refreshHz !== null) virtualTime = ++tick * 1_000 / refreshHz;
      callback(refreshHz === null ? timestamp : virtualTime);
    });
  };
  GPUDevice.prototype.createCommandEncoder = function (descriptor) {
    if (descriptor?.label === "DirectX identity present" ||
        descriptor?.label === "DirectX transformed present") {
      handingOff = true;
    }
    return createEncoder.call(this, descriptor);
  };
  GPUQueue.prototype.onSubmittedWorkDone = function (...args) {
    const completion = submittedWorkDone.apply(this, args);
    if (handingOff) {
      handingOff = false;
      const row = accepted.shift();
      if (!row) {
        drained.reject(Error("DXGI compositor handed off a frame without admission"));
        return completion;
      }
      row.acceptedToHandoffMs = time() - row.acceptedAt;
      row.browserRefreshInterval = browserInterval;
      // The compositor's receipt is registered immediately after canvas handoff.
      void completion.then(() => {
        outstanding--;
        if (++retired === rows.length) drained.resolve();
      }, drained.reject);
    }
    return completion;
  };
  GPUBuffer.prototype.mapAsync = function (...args) {
    maps++;
    return mapAsync.apply(this, args);
  };

  try {
    await probe.measure_dxgi_waitable(canvas, latency, rows.length, (frame, phase) => {
      const row = rows[frame];
      if (phase === 0) {
        row.waitStartedAt = time();
      } else if (phase === 1) {
        row.guestBlockedMs = time() - row.waitStartedAt;
        row.startCpu = performance.now();
      } else {
        row.presentCpuMs = performance.now() - row.startCpu;
        row.acceptedAt = time();
        row.outstandingPayloadBytes = ++outstanding * frameBytes;
        accepted.push(row);
      }
    }, drained.promise);
    const measured = rows.slice(warm);
    const cadence = measured.map(row => row.browserRefreshInterval).sort((a, b) => a - b);
    const median = cadence[Math.floor(cadence.length / 2)];
    const peakOutstanding = Math.max(...measured.map(row => row.outstandingPayloadBytes));
    if (maps || outstanding || accepted.length || retired !== rows.length ||
        measured.some(row => !Number.isFinite(row.guestBlockedMs) ||
          !Number.isFinite(row.acceptedToHandoffMs) || !Number.isFinite(row.browserRefreshInterval)) ||
        median <= 0 || peakOutstanding !== latency * frameBytes) {
      throw Error(`DXGI waitable observation failed (maps=${maps}, retired=${retired}, payload=${peakOutstanding})`);
    }
    return {
      name: `dxgi-waitable-${refreshHz === null ? "stock-raf" : `virtual-${refreshHz}hz`}-latency-${latency}`,
      timingFields: ["guestBlockedMs", "acceptedToHandoffMs", "browserTimerJitterMs", "outstandingPayloadBytes", "presentCpuMs"],
      ringdx: measured.map(row => [
        row.guestBlockedMs,
        row.acceptedToHandoffMs,
        Math.abs(row.browserRefreshInterval - median),
        row.outstandingPayloadBytes,
        row.presentCpuMs,
      ]),
      stats: {
        requestedVirtualRefreshHz: refreshHz,
        observedBrowserRefreshHz: 1_000 / median,
        renderSlots: Math.max(2, latency),
        waitableFrameLatency: latency,
        peakOutstandingPayloadBytes: peakOutstanding,
        internalReadbacks: maps,
      },
    };
  } finally {
    window.requestAnimationFrame = nativeAnimationFrame;
    GPUDevice.prototype.createCommandEncoder = createEncoder;
    GPUQueue.prototype.onSubmittedWorkDone = submittedWorkDone;
    GPUBuffer.prototype.mapAsync = mapAsync;
  }
}

try {
  await init();
  const query = new URLSearchParams(location.search);
  const warm = Math.max(4, Number(query.get("warm")));
  const samples = Number(query.get("samples"));
  const timed = gpuTimers(samples);
  const probe = await setup(document.querySelector("#ring"));
  const scenarios = [];
  await probe.verify_submitted_shares();
  const { values: handoff, calls, promises } = await recordHandoff(probe, samples);
  scenarios.push({
    name: "keyed-transfer",
    timingFields: ["releaseToAcquireMs", "releaseToSubmitMs", "releaseToCompletionMs"],
    ringdx: Array.from({ length: samples }, (_, i) => Array.from(handoff.slice(i * 3, i * 3 + 3))),
    stats: { internalReadbacks: 0, textureUploadBytes: 0, acquisitions: calls, promiseOperations: promises },
  });
  for (const float of [false, true]) {
    const canvas = document.createElement("canvas");
    canvas.width = 160;
    canvas.height = 96;
    let operations = 0, warmPipelines = 0;
    const current = GPUCanvasContext.prototype.getCurrentTexture;
    const pipeline = GPUDevice.prototype.createRenderPipeline;
    const bindPipeline = GPURenderPassEncoder.prototype.setPipeline;
    const distinct = new Set();
    let bindings = 0;
    GPUCanvasContext.prototype.getCurrentTexture = function () {
      if (this.canvas === canvas) operations++;
      return current.call(this);
    };
    GPUDevice.prototype.createRenderPipeline = function (descriptor) {
      if (operations >= 2) warmPipelines++;
      return pipeline.call(this, descriptor);
    };
    // The only draw in this workload is the transformed present. Compare
    // the actual pipeline object even on each version's first submission.
    GPURenderPassEncoder.prototype.setPipeline = function (selected) {
      bindings++;
      distinct.add(selected);
      return bindPipeline.call(this, selected);
    };
    try {
      const rows = await probe.measure_resize_versions(canvas, float, samples, () => performance.now());
      if (operations !== (samples + 1) * 2 || warmPipelines)
        throw Error(`resize comparison used ${operations} canvas operations and ${warmPipelines} warm pipelines`);
      if (bindings !== operations || distinct.size !== 1)
        throw Error(`resize bound ${distinct.size} distinct pipelines in ${bindings} draws for ${operations} presents`);
      for (const version of [0, 1]) {
        const values = [];
        for (let i = 0; i < rows.length; i += 4)
          if (rows[i] === version) values.push(Array.from(rows.slice(i + 1, i + 4)));
        if (values.length !== samples) throw Error("missing resize pair");
        scenarios.push({
          name: `resize-1.${6 + version}-${float ? "float" : "sdr"}`,
          timingFields: ["resizeMs", "firstPresentMs", "throughHandoffMs"],
          ringdx: values, stats: {
            warmPipelines, canvasOperationsPerFrame: 1,
            distinctPipelinesAcrossVersions: distinct.size, pipelineBindingsPerFrame: bindings / operations,
          },
        });
      }
    } finally {
      GPUCanvasContext.prototype.getCurrentTexture = current;
      GPUDevice.prototype.createRenderPipeline = pipeline;
      GPURenderPassEncoder.prototype.setPipeline = bindPipeline;
    }
  }
  for (const count of [1, 64, 1024]) {
    scenarios.push(await recordOffers(probe, count, samples));
  }
  for (const [width, height] of [[640, 480], [1280, 720], [1920, 1080], [3840, 2160]]) {
    for (const [kind, name] of ["full", "dirty", "dirty-and-scroll", "transformed"].entries()) {
      const canvas = document.createElement("canvas");
      canvas.width = width;
      canvas.height = height;
      const { rows, counters } = await recordHistory(probe, canvas, kind, warm, samples);
      if (kind === 3 && counters.renderPasses !== samples)
        throw Error("expected one transformed pass per present");
      const gpu = kind === 3 ? await timeFullPasses(timed, probe, canvas, warm, samples) : null;
      scenarios.push({
        name: `${width}x${height}-${name}`,
        timingFields: ["preparationMs", "retirementObservationMs", ...(gpu ? ["fullPassGpuMs"] : [])],
        ringdx: Array.from({ length: samples }, (_, i) =>
          [rows[i * 2], rows[i * 2 + 1], ...(gpu ? [gpu[i]] : [])]),
        stats: {
          historyCopyBytesPerFrame: rows[2 * samples] / samples,
          internalReadbacks: rows[2 * samples + 1],
          ...counters,
        },
      });
    }
  }
  for (const [width, height] of [[1920, 1080], [3840, 2160]]) {
    const canvas = document.createElement("canvas");
    canvas.width = width;
    canvas.height = height;
    const rows = await probe.measure_dxgi_desktop_capture(canvas, warm, samples, () => performance.now());
    scenarios.push({
      name: `${width}x${height}-capture`,
      ringdx: Array.from({ length: samples }, (_, index) => [rows[index * 2], rows[index * 2 + 1]]),
      stats: {
        captureCopyBytesPerFrame: rows[2 * samples] / samples,
        internalReadbacks: rows[2 * samples + 1],
      },
    });
  }
  for (const refreshHz of [null, 60, 120]) {
    for (const latency of [1, 2, 3]) {
      scenarios.push(await recordWaitable(probe, refreshHz, latency, warm, samples));
    }
  }
  await fetch("/result", { method: "POST", body: JSON.stringify({ data: {
    browser: navigator.userAgent,
    timingFields: ["preparationMs", "retirementObservationMs"],
    scenarios,
  } }) });
} catch (error) {
  await fetch("/result", { method: "POST", body: JSON.stringify({ error: String(error), stack: error.stack }) });
}
