import init, {
  setup_present_workload,
  verify_copy_rectangles,
  verify_present_windows,
} from "./generated/browser_fixture.js";

async function scenario(width, height, latency, copy, overlay, warm, samples) {
  const canvas = document.querySelector("#ring");
  canvas.width = width;
  canvas.height = height;
  const fixture = await setup_present_workload(
    canvas,
    latency,
    copy,
    overlay,
    false,
  );
  const fences = [];
  let retire = null,
    copied = 0,
    canvasBytes = 0,
    maxBacklog = 0,
    waits = 0;
  const done = GPUQueue.prototype.onSubmittedWorkDone,
    copyTexture = GPUCommandEncoder.prototype.copyTextureToTexture;
  GPUQueue.prototype.onSubmittedWorkDone = function (...args) {
    const promise = done.apply(this, args);
    retire = promise;
    return promise;
  };
  GPUCommandEncoder.prototype.copyTextureToTexture = function (from, to, size) {
    const bytes =
      4 *
      (size.width ?? size[0]) *
      (size.height ?? size[1] ?? 1) *
      (size.depthOrArrayLayers ?? size[2] ?? 1);
    // The final canvas transfer can use an identity copy instead of a
    // render pass. It is separate from back-buffer and overlay traffic.
    if (this.label === "DirectX identity present") {
      if (bytes !== width * height * 4) throw Error("incomplete canvas copy");
      canvasBytes += bytes;
    } else {
      copied += bytes;
    }
    return copyTexture.call(this, from, to, size);
  };
  const rows = [];
  let before;
  async function drain() {
    await Promise.all(fences.map((f) => f.done));
    fences.length = 0;
  }
  try {
    for (let i = 0; i < warm + samples; i++) {
      if (i === warm) {
        await drain();
        before = fixture.counters();
        copied = canvasBytes = 0;
        maxBacklog = 0;
        waits = 0;
      }
      const t0 = performance.now();
      fixture.render(i);
      let t1 = performance.now(),
        preparation = 0,
        backpressure = 0;
      for (let attempt = 0; ; attempt++) {
        retire = null;
        const start = performance.now(),
          accepted = fixture.try_present(1),
          end = performance.now();
        preparation += end - start;
        while (fences.length && fences[0].complete) fences.shift();
        if (accepted) {
          if (!retire) throw Error("accepted present without queue receipt");
          const f = { complete: false, done: retire };
          fences.push(f);
          maxBacklog = Math.max(maxBacklog, fences.length);
          f.done.then(() => (f.complete = true));
          if (i >= warm)
            rows.push([t1 - t0, preparation, backpressure, end - t0]);
          break;
        }

        waits++;
        if (attempt > 64)
          throw Error("present failed to accept a retired backing");
        if (fences.length) await fences[0].done;
        else await scheduler.yield();
        backpressure += performance.now() - end;
      }
    }
    await drain();
    const stats = Array.from(fixture.counters(), (n, i) =>
      Number(n - before[i]),
    );
    if (stats[4] !== samples || stats[1] !== 0 || maxBacklog > latency)
      throw Error(
        "incorrect present counters " +
          JSON.stringify({ stats, maxBacklog, latency }),
      );
    const expectedCopy =
      samples * ((copy ? 4 * width * height : 0) + (overlay ? 256 : 0));
    if (
      copied !== expectedCopy ||
      (canvasBytes !== 0 && canvasBytes !== samples * width * height * 4) ||
      (warm >= 4 && stats[0] !== samples * (overlay ? 256 : 0))
    )
      throw Error(
        "unexpected present bandwidth " +
          JSON.stringify({ copied, canvasBytes, expectedCopy, uploaded: stats[0] }),
      );
    await fixture.verify(warm + samples - 1);
    const retiredBackBuffers = await fixture.verify_resize_retirement();
    if (retiredBackBuffers !== (copy ? 1 : 3)) throw Error("retired back buffer count");
    return {
      name: [
        width + "x" + height,
        copy ? "copy" : "flip-ex",
        "latency" + latency,
        overlay ? "glyph-shared" : "plain",
      ].join("-"),
      ringdx: rows,
      stats: {
        presentationInterval: "immediate",
        accepted: stats[4],
        peakQueueBacklog: maxBacklog,
        retiredBackBuffers,
        blockedAttempts: waits,
        textureUploadBytes: stats[0],
        explicitReadbacks: stats[1],
        textureCopyBytes: copied + canvasBytes,
        canvasCopyBytes: canvasBytes,
        internalCopyBytes: copied,
        drawSubmissions: stats[2],
        drawRenderPasses: stats[3],
        displayStatsAvailable: !!Number(fixture.counters()[5]),
      },
    };
  } finally {
    GPUQueue.prototype.onSubmittedWorkDone = done;
    GPUCommandEncoder.prototype.copyTextureToTexture = copyTexture;
    fixture.free();
  }
}
// All three admissions happen in the same browser turn. The synchronized retry must
// reach a rendering opportunity while consecutive forced submissions replace the canvas image.
async function synchronizedFlips() {
  const canvas = document.querySelector("#ring");
  canvas.width = 32;
  canvas.height = 8;
  const fixture = await setup_present_workload(canvas, 3, false, false, true);
  try {
    let refreshed = false;
    requestAnimationFrame(() => {
      refreshed = true;
    });
    fixture.render(0);
    if (!fixture.try_present(1)) throw Error("first synchronized flip blocked");
    fixture.render(0);
    if (fixture.try_present(1) || !fixture.try_present(0x101))
      throw Error("forced flip did not bypass the pending refresh");
    fixture.render(1);
    if (
      !fixture.try_present(0x101) ||
      refreshed ||
      fixture.counters()[4] !== 3n
    )
      throw Error("consecutive forced flip was not accepted");
    const snapshot = createImageBitmap(canvas);
    fixture.render(0);
    await fixture.wait_present();
    if (!refreshed || fixture.counters()[4] !== 4n)
      throw Error(
        "blocking flip returned before the host rendering opportunity",
      );
    const bitmap = await snapshot,
      context = new OffscreenCanvas(32, 8).getContext("2d");
    context.drawImage(bitmap, 0, 0);
    bitmap.close();
    const rgba = context.getImageData(25, 0, 1, 1).data;
    if (rgba.join() !== "48,64,80,255")
      throw Error("last forced frame canvas pixel " + rgba);
    await fixture.verify(0);
  } finally {
    fixture.free();
  }
}
// Hold the browser's rendering opportunity and (at latency one) the outstanding GPU
// receipt. Lifecycle transitions must wake a suspended call without retiring that GPU work.
async function visibilityWait(teardown) {
  const canvas = document.querySelector("#ring");
  canvas.width = 32;
  canvas.height = 8;
  const fixture = await setup_present_workload(
      canvas,
      teardown ? 3 : 1,
      false,
      false,
      true,
    ),
    raf = window.requestAnimationFrame,
    cancel = window.cancelAnimationFrame,
    done = GPUQueue.prototype.onSubmittedWorkDone,
    frames = new Map(),
    gate = Promise.withResolvers(),
    hiddenDescriptor = Object.getOwnPropertyDescriptor(document, "hidden");
  let serial = 0,
    hidden = false,
    pending;
  let timeout,
    borrowed = false;
  const deadline = new Promise((_, fail) => {
    timeout = setTimeout(
      () => fail(Error("occlusion did not wake pending present")),
      2000,
    );
  });
  const wait = () => {
    borrowed = true;
    return Promise.race([
      fixture.wait_present().finally(() => {
        borrowed = false;
      }),
      deadline,
    ]);
  };
  window.requestAnimationFrame = (cb) => {
    frames.set(++serial, cb);
    return serial;
  };
  window.cancelAnimationFrame = (id) => frames.delete(id);
  if (!teardown)
    GPUQueue.prototype.onSubmittedWorkDone = function (...args) {
      return done.apply(this, args).then(() => gate.promise);
    };
  Object.defineProperty(document, "hidden", {
    configurable: true,
    get: () => hidden,
  });
  try {
    fixture.render(0);
    if (!fixture.try_present(1) || frames.size !== 1 || fixture.try_present(1))
      throw Error("missing busy synchronized flip");
    let settled = false;
    pending = wait().then((ok) => {
      settled = true;
      return ok;
    });
    await scheduler.yield();
    if (settled) throw Error("pending flip accepted before host or GPU");
    if (teardown)
      window.dispatchEvent(
        new PageTransitionEvent("pagehide", { persisted: true }),
      );
    else {
      hidden = true;
      document.dispatchEvent(new Event("visibilitychange"));
    }
    if (
      (await pending) ||
      frames.size !== 0 ||
      fixture.counters()[4] !== 1n ||
      fixture.try_present(0x101)
    )
      throw Error(
        "hidden window submitted work or retained a scheduled refresh",
      );
    if (!fixture.check_occluded(1, false) || fixture.check_occluded(0, false)
        || !fixture.check_occluded(0, true))
      throw Error("CheckDeviceState lost the distinction between HWND and fullscreen ownership");
    if (teardown)
      window.dispatchEvent(
        new PageTransitionEvent("pageshow", { persisted: true }),
      );
    else {
      hidden = false;
      document.dispatchEvent(new Event("visibilitychange"));
      if (fixture.try_present(1))
        throw Error("hiding the window retired unsignalled GPU work");
    }
    gate.resolve();
    pending = wait();
    if (!(await pending) || frames.size !== 1 || fixture.counters()[4] !== 2n)
      throw Error("visible output did not resume");
  } finally {
    clearTimeout(timeout);
    gate.resolve();
    try {
      if (!borrowed) fixture.free();
      if (!borrowed && frames.size)
        throw Error("destroyed window retained a scheduled refresh");
    } finally {
      window.requestAnimationFrame = raf;
      window.cancelAnimationFrame = cancel;
      GPUQueue.prototype.onSubmittedWorkDone = done;
      if (hiddenDescriptor)
        Object.defineProperty(document, "hidden", hiddenDescriptor);
      else delete document.hidden;
    }
  }
}
function canvasPixels(canvas) {
  const ctx = new OffscreenCanvas(canvas.width, canvas.height).getContext("2d");
  ctx.drawImage(canvas, 0, 0);
  return ctx.getImageData(0, 0, canvas.width, canvas.height).data;
}
async function copyRectangles() {
  const canvas = document.querySelector("#ring");
  canvas.width = 8;
  canvas.height = 4;
  for (const eight of [false, true]) {
    let rgba;
    await verify_copy_rectangles(canvas, eight, () => {
      rgba = canvasPixels(canvas);
      const desktop = new Uint8Array(10 * 6 * 4);
      for (let i = 0; i < desktop.length; i += 4)
        desktop.set([22, 44, 88, 255], i);
      for (let y = 0; y < 4; ++y)
        desktop.set(rgba.subarray(y * 32, (y + 1) * 32), 4 * (11 + y * 10));
      return desktop;
    });
    for (let y = 0; y < 4; y++)
      for (let x = 0; x < 8; x++) {
        let expected = [176, 32, 48, 255];
        if (y === 1 || y === 2) {
          if (x < 2) expected = [48, 176, 64, 255];
          if (x >= (eight ? 2 : 4) && x < 6) expected = [48, 64, 176, 255];
        }
        const i = (8 * y + x) * 4;
        if (expected.some((byte, n) => rgba[i + n] !== byte))
          throw Error(
            "copy rectangle pixel " + [eight, x, y, ...rgba.slice(i, i + 4)],
          );
      }
  }
}
async function presentWindows() {
  const primary = document.querySelector("#ring"),
    alternate = document.querySelector("#raw");
  for (const canvas of [primary, alternate]) {
    canvas.width = 4;
    canvas.height = 2;
  }
  const request = GPUAdapter.prototype.requestDevice;
  let devices = 0;
  GPUAdapter.prototype.requestDevice = function (...args) {
    devices++;
    return request.apply(this, args);
  };
  const frames = new Map();
  try {
    await verify_present_windows(primary, alternate, (other) => {
      frames.set(other, canvasPixels(other ? alternate : primary));
    });
  } finally {
    GPUAdapter.prototype.requestDevice = request;
  }
  if (devices !== 1) throw Error("multiple GPU devices for two windows");
  for (const other of [false, true]) {
    const rgba = frames.get(other);
    for (let y = 0; y < 2; y++)
      for (let x = 0; x < 4; x++) {
        const expected = other
          ? x === 0
            ? [48, 176, 64]
            : [48, 64, 176]
          : x === 3
            ? [224, 192, 0]
            : [176, 32, 48];
        const i = 4 * (y * 4 + x);
        if (expected.some((v, n) => rgba[i + n] !== v) || rgba[i + 3] !== 255)
          throw Error(
            "routed window pixel " + [other, x, y, ...rgba.slice(i, i + 4)],
          );
      }
  }
}
try {
  await init();
  await synchronizedFlips();
  await visibilityWait(false);
  await visibilityWait(true);
  await copyRectangles();
  await presentWindows();
  const adapter = await navigator.gpu.requestAdapter(),
    q = new URLSearchParams(location.search),
    scenarios = [];
  for (const [w, h] of [
    [1920, 1080],
    [2560, 1440],
  ])
    for (const overlay of [false, true])
      for (const latency of [1, 2, 3])
        for (const copy of [false, true])
          scenarios.push(
            await scenario(
              w,
              h,
              latency,
              copy,
              overlay,
              +q.get("warm"),
              +q.get("samples"),
            ),
          );
  await fetch("/result", {
    method: "POST",
    body: JSON.stringify({
      data: {
        browser: navigator.userAgent,
        adapter: {
          vendor: adapter.info.vendor,
          architecture: adapter.info.architecture,
        },
        timingFields: [
          "renderCallMs",
          "presentCallMs",
          "waitForFrameLatencyMs",
          "frameThroughAcceptedMs",
        ],
        scenarios,
      },
    }),
  });
} catch (e) {
  await fetch("/result", {
    method: "POST",
    body: JSON.stringify({ error: String(e), stack: e.stack }),
  });
}
