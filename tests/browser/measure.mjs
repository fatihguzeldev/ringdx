import { gpuTimers } from "./gpu-time.mjs";
import { reference } from "./reference.mjs";

const errors = [];
addEventListener("error", (e) => errors.push(e.message));
addEventListener("unhandledrejection", (e) => errors.push(String(e.reason)));

async function run() {
  const { default: init, setup } = await import(
    "./generated/browser_fixture.js"
  );
  await init();
  const code = await (await fetch("fixed.wgsl")).text();
  const adapter = await navigator.gpu?.requestAdapter();
  if (!adapter) throw Error("no WebGPU adapter");
  const timeGpu = gpuTimers();
  const candidate = await setup(document.querySelector("#ring"));
  await candidate.verify_depth();
  await candidate.verify_packed();
  await candidate.verify_stages();
  await candidate.verify_stencil();
  await candidate.verify_flips();
  const baseline = await reference(
    adapter,
    code,
    document.querySelector("#raw"),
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
    await candidate.verify_copy();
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
      const runs = [[], []],
        before = [...candidate.stats()];
      for (let i = 0; i < warm + samples; i++) {
        for (const j of [i % 2, 1 - (i % 2)]) {
          const p = [baseline, candidate][j],
            t0 = performance.now();
          p.frame(ordered);
          const t1 = performance.now();
          p.submit();
          if (present) p.present();
          const t2 = performance.now();
          await p.wait();
          const t3 = performance.now();
          if (i >= warm) runs[j].push([t1 - t0, t2 - t1, t3 - t2, t3 - t0]);
        }
      }
      const stats = [...candidate.stats()].map((n, i) => n - before[i]);
      const gpu = [[], []];
      if (adapter.features.has("timestamp-query")) {
        for (let i = 0; i < warm + samples; i++) {
          for (const j of [i % 2, 1 - (i % 2)]) {
            const p = [baseline, candidate][j];
            const ms = await timeGpu(() => {
              p.frame(ordered);
              p.submit();
              if (present) p.present();
            });
            if (ms === null) throw Error("expected render pass timestamp");
            if (i >= warm) gpu[j].push(ms);
          }
        }
      }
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
  if ([...errors, ...baseline.errors].length)
    throw Error([...errors, ...baseline.errors].join("\n"));
  const { vendor, architecture, device, description } = adapter.info;
  return {
    browser: navigator.userAgent,
    adapter: { vendor, architecture, device, description },
    features: baseline.features,
    limits: baseline.limits,
    warm,
    samples,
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
