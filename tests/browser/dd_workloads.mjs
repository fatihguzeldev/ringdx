import init, {
  setup_directdraw_workload,
} from "./generated/browser_fixture.js";

const names = [
  "dd1-palette-640x480",
  "dd1-dirty-rgb565-800x600",
  "dd1-stable-flip-1920x1080",
  "dd7-10000-keyed-sprites-1920x1080",
  "dd7-stable-flip-2560x1440",
  "dd7-10000-keyed-sprites-2560x1440",
  "d3d7-draw-dd7-flip-1920x1080",
  "dd2-first-present-after-mode-switch",
  "dd7-gamma-only-800x600",
  "dd1-10000-clipped-blits-1920x1080",
];

// Compare the entire canvas against the known image, independently of RingDX's
// surface storage. Keep canvas transfer, hashing and reference work outside timing.
async function verifyCanvas(canvas, mode, frame) {
  const copy = document.createElement("canvas");
  const w = (copy.width = canvas.width),
    h = (copy.height = canvas.height);
  const ctx = copy.getContext("2d", { willReadFrequently: true });
  ctx.drawImage(canvas, 0, 0);
  const actual = ctx.getImageData(0, 0, w, h).data;
  const odd = frame % 2 === 1;
  if (mode === 7 && (w !== (odd ? 640 : 800) || h !== (odd ? 480 : 600)))
    throw Error("wrong canvas size after display mode switch");
  const dx = Math.floor(w / 100),
    dy = Math.floor(h / 100);
  for (let y = 0, i = 0; y < h; y++) {
    for (let x = 0; x < w; x++, i += 4) {
      let rgb = 0;
      const changing = odd ? 0xff0000 : 0x00ff00;
      if (mode === 0) rgb = x < w / 2 ? changing : 0x0000ff;
      else if (mode === 1) {
        if (x >= 10 && x < 42 && y >= 12 && y < 28) rgb = changing;
      } else if (mode === 7 || mode === 8) {
        rgb = changing;
      } else if (mode === 6) {
        rgb = x >= 10 && x < 42 && y >= 12 && y < 28 ? 0xffffff : changing;
      } else {
        rgb = odd ? 0x0000ff : 0;
        if (
          (mode === 3 || mode === 5 || (mode === 9 && x >= 2)) &&
          x < 100 * dx &&
          y < 100 * dy &&
          x % dx < 4 &&
          y % dy < 4 &&
          ((x % dx) + (y % dy)) % 2 === 0
        )
          rgb = changing;
      }
      if (
        actual[i] !== rgb >> 16 ||
        actual[i + 1] !== ((rgb >> 8) & 255) ||
        actual[i + 2] !== (rgb & 255) ||
        actual[i + 3] !== 255
      ) {
        throw Error(
          names[mode] +
            " frame " +
            frame +
            " at " +
            [x, y] +
            ": got " +
            actual.slice(i, i + 4) +
            " expected rgb " +
            rgb.toString(16),
        );
      }
    }
  }
  const digest = new Uint8Array(await crypto.subtle.digest("SHA-256", actual));
  return Array.from(digest, (n) => n.toString(16).padStart(2, "0")).join("");
}

async function checkLifetime(p) {
  const submit = GPUQueue.prototype.submit,
    writeTexture = GPUQueue.prototype.writeTexture,
    allocate = GPUDevice.prototype.createTexture;
  let submissions = 0, writes = 0, allocations = 0;
  GPUQueue.prototype.submit = function (...args) {
    submissions++;
    return submit.apply(this, args);
  };
  GPUQueue.prototype.writeTexture = function (...args) {
    writes++;
    return writeTexture.apply(this, args);
  };
  GPUDevice.prototype.createTexture = function (desc) {
    if (desc.label === "legacy surface") allocations++;
    return allocate.call(this, desc);
  };
  try {
    const before = p.stats(), start = performance.now();
    p.queries();
    const queries = { callsPerOperation: 100000, ms: performance.now() - start,
      submissions, writes, allocations };
    if (submissions || writes || allocations || p.stats().some((n,i) => n !== before[i]))
      throw Error("DirectDraw query emitted GPU work");
    const restoration = [];
    for (const count of [1, 32, 512]) {
      allocations = submissions = 0;
      const [retiring, both, live, queued, afterWait] =
        Array.from(await p.restoration(count), Number);
      const bytes = count * 16 * 16 * 2;
      const row = { count, allocations, submissions, retiring, both, live, queued, afterWait };
      if (allocations !== 2 * count || !submissions || retiring !== bytes ||
          both !== 2 * bytes || live !== bytes || queued !== bytes || afterWait)
        throw Error("restore/retirement " + JSON.stringify(row));
      restoration.push(row);
    }
    return { queries, restoration };
  } finally {
    GPUQueue.prototype.submit = submit;
    GPUQueue.prototype.writeTexture = writeTexture;
    GPUDevice.prototype.createTexture = allocate;
  }
}

export async function runDirectDraw(warm, samples) {
  const scenarios = [];
  let lifetime;
  const canvas = document.createElement("canvas");
  const p = await setup_directdraw_workload(canvas, 0);
  try {
    lifetime = await checkLifetime(p);
    for (const [mode, name] of names.entries()) {
      if (mode) p.configure(mode);
      await p.wait();
      const pixels = [];
      for (let frame = 1; frame <= 2; frame++) {
        p.frame();
        await p.present();
        pixels.push(await verifyCanvas(canvas, mode, frame));
        await p.wait();
      }
      const submit = GPUQueue.prototype.submit;
      const beginPass = GPUCommandEncoder.prototype.beginRenderPass;
      const copyTexture = GPUCommandEncoder.prototype.copyTextureToTexture;
      const writeTexture = GPUQueue.prototype.writeTexture;
      const allocate = GPUDevice.prototype.createTexture;
      const stats = { queueSubmissions: 0, renderPasses: 0, identityCopies: 0,
        textureWrites: 0, allocations: 0, gammaWrites: 0 };
      const ringdx = [];
      for (let i = 0; i < warm; i++) {
        p.frame();
        await p.present();
        await p.wait();
      }
      const before = p.stats();
      GPUQueue.prototype.submit = function (...args) {
        stats.queueSubmissions++;
        return submit.apply(this, args);
      };
      GPUDevice.prototype.createTexture = function (desc) {
        if (desc.label === "legacy surface") stats.allocations++;
        return allocate.call(this, desc);
      };
      GPUQueue.prototype.writeTexture = function (...args) {
        stats.textureWrites++;
        const tex = args[0].texture;
        if (mode === 8 && tex.width === 256 && tex.height === 1) stats.gammaWrites++;
        return writeTexture.apply(this, args);
      };
      GPUCommandEncoder.prototype.copyTextureToTexture = function (source, target, size) {
        if (this.label === "DirectX identity present") {
          if ((size.width ?? size[0]) !== canvas.width || (size.height ?? size[1]) !== canvas.height)
            throw Error("incomplete DirectDraw canvas copy");
          stats.identityCopies++;
        }
        return copyTexture.apply(this, arguments);
      };
      GPUCommandEncoder.prototype.beginRenderPass = function (...args) {
        stats.renderPasses++;
        return beginPass.apply(this, args);
      };
      try {
        for (let i = 0; i < samples; i++) {
          const start = performance.now();
          p.frame();
          const prepared = performance.now();
          await p.present();
          const presented = performance.now();
          await p.wait();
          const done = performance.now();
          ringdx.push([
            prepared - start,
            presented - prepared,
            done - presented,
            done - start,
          ]);
        }
      } finally {
        GPUDevice.prototype.createTexture = allocate;
        GPUQueue.prototype.submit = submit;
        GPUQueue.prototype.writeTexture = writeTexture;
        GPUCommandEncoder.prototype.beginRenderPass = beginPass;
        GPUCommandEncoder.prototype.copyTextureToTexture = copyTexture;
      }
      const [uploads, uploadBytes, readbacks] = Array.from(p.stats(), (v, i) =>
        Number(v - before[i]),
      );
      Object.assign(stats, { uploads, uploadBytes, readbacks });
      const stable = [2, 4, 6, 7, 8].includes(mode);
      const passes = [0, 6, 7, 8].includes(mode) ? 2 : 1;
      const expectedBytes =
        mode === 0 ? 4 : mode === 1 ? 32 * 16 * 4 : stable ? 0 : null;
      const keyed = [3, 5, 9].includes(mode);
      if (
        stats.allocations !== (mode === 7 ? samples : 0) ||
        (mode === 8 && (stats.gammaWrites !== samples || stats.textureWrites !== samples)) ||
        (keyed && uploadBytes > samples * canvas.width * canvas.height * 2) ||
        stats.queueSubmissions !== samples * passes ||
        (stats.identityCopies !== 0 && stats.identityCopies !== samples) ||
        stats.renderPasses + stats.identityCopies !== samples * passes ||
        readbacks !== 0 ||
        uploads !== (stable ? 0 : samples) ||
        (expectedBytes !== null && uploadBytes !== samples * expectedBytes)
      ) {
        throw Error(name + " counters: " + JSON.stringify(stats));
      }
      scenarios.push({ name, pixels, stats, ringdx });
    }
  } finally {
    p.free();
  }
  return {
    workload: "dd",
    lifetime,
    warm,
    samples,
    timingFields: [
      "prepareMs",
      "presentCallMs",
      "queueWaitMs",
      "throughQueueDoneMs",
    ],
    scenarios,
  };
}

const params = new URLSearchParams(location.search);
try {
  await init();
  const adapter = await navigator.gpu.requestAdapter();
  if (!adapter) throw Error("no WebGPU adapter");
  const data = await runDirectDraw(
    Number(params.get("warm")),
    Number(params.get("samples")),
  );
  const { vendor, architecture, device, description } = adapter.info;
  data.browser = navigator.userAgent;
  data.adapter = { vendor, architecture, device, description };
  await fetch("/result", { method: "POST", body: JSON.stringify({ data }) });
} catch (error) {
  await fetch("/result", {
    method: "POST",
    body: JSON.stringify({ error: String(error), stack: error?.stack }),
  });
}
