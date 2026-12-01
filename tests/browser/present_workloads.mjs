import init, { setup_present_workload } from "./generated/browser_fixture.js";

async function scenario(width, height, latency, copy, overlay, warm, samples) {
  const canvas = document.querySelector("#ring");
  canvas.width = width;
  canvas.height = height;
  const fixture = await setup_present_workload(canvas, latency, copy, overlay);
  const fences = [];
  let retire = null,
    copied = 0,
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
    copied +=
      4 *
      (size.width ?? size[0]) *
      (size.height ?? size[1] ?? 1) *
      (size.depthOrArrayLayers ?? size[2] ?? 1);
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
        copied = 0;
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
          accepted = fixture.try_present(),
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
    await fixture.verify(warm + samples - 1);
    return {
      name: [
        width + "x" + height,
        copy ? "copy" : "flip-ex",
        "latency" + latency,
        overlay ? "glyph-shared" : "plain",
      ].join("-"),
      ringdx: rows,
      stats: {
        accepted: stats[4],
        peakQueueBacklog: maxBacklog,
        blockedAttempts: waits,
        textureUploadBytes: stats[0],
        explicitReadbacks: stats[1],
        textureCopyBytes: copied,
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
try {
  await init();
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
