import { observeGpu } from "./gpu_observer.mjs";
import { verifySharedQueues } from "./fences.mjs";
import init, { setup } from "./generated/browser_fixture.js";
import { verifyD3d10DrawAuto } from "./d3d10_draw_auto.mjs";

const errors = [];
const checks = [];

// A Wasm trap can leave the pending check unresolved. Report it while the
// exception and its stack are still available instead of waiting for timeout.
const uncaught = new Promise((_, reject) => {
  addEventListener("error", (event) => reject(event.error ?? Error(event.message)));
  addEventListener("unhandledrejection", ({ reason }) => reject(reason));
});

async function check(name, action) {
  const start = performance.now();
  await fetch("/progress", { method: "POST", body: `Running ${name}` });
  try {
    const value = await action();
    checks.push({ name, status: "passed", elapsedMs: performance.now() - start });
    return value;
  } catch (error) {
    checks.push({ name, status: "failed", error: String(error) });
    throw error;
  }
}

function report(path, data) {
  return fetch(path, { method: "POST", body: JSON.stringify(data) });
}

async function run() {
  const adapter = await navigator.gpu?.requestAdapter();
  const browser = navigator.userAgent;
  if (!adapter) {
    return { browser, adapterStatus: "unavailable", checks, scenarios: [] };
  }

  const requestDevice = GPUAdapter.prototype.requestDevice;
  const limits = {};
  let features, selectedAdapter, granted, requested;
  GPUAdapter.prototype.requestDevice = async function (...args) {
    const device = await requestDevice.apply(this, args);
    granted = device;
    requested = {features: Array.from(args[0]?.requiredFeatures ?? []), limits: {...args[0]?.requiredLimits}};
    const { vendor, architecture, device: adapterDevice, description } = this.info;
    const { subgroupMinSize, subgroupMaxSize } = this.info;
    selectedAdapter = { vendor, architecture, device: adapterDevice, description, subgroupMinSize, subgroupMaxSize };
    features = Array.from(device.features);
    for (const key in device.limits) {
      if (typeof device.limits[key] === "number") limits[key] = device.limits[key];
    }
    device.addEventListener("uncapturederror", ({ error }) => errors.push(error.message));
    return device;
  };

  let candidate;
  try {
    await init();
    candidate = await check("RingDX WebGPU device", () => setup(document.querySelector("#ring")));
  } finally {
    GPUAdapter.prototype.requestDevice = requestDevice;
  }

  const observer = observeGpu();
  try {
    await check("GPU observation controls", () => observer.controls(granted));
    const { verifyWebCodecs } = await import("./webcodecs.mjs");
    const webCodecs = await check("WebCodecs VP8 round trip", () => verifyWebCodecs(candidate));
    if (webCodecs.status === "unavailable") checks.at(-1).status = "unavailable";
    await check("DirectDraw keys, aliases and flips", () => candidate.verify_flips());
    await check("Retained scenes, picking and flip backings", () => candidate.verify_retained());
    const raw = await check("D3D profile admission and guest identity", () => candidate.verify_browser_profiles());
    const profiles = {};
    for (let i = 0; i < raw.length; i += 5) {
      const [level, supported, tiledTier, typedUavLoads, defaultTextureMap] = raw.slice(i, i + 5);
      profiles[level] = { supported: !!supported, tiledTier, typedUavLoads, defaultTextureMap };
    }
    await check("D3D11 CopyResource red and blue replay", () => candidate.verify_copy_replay());
    await check("Programmable rendering", () => candidate.verify_programmable());
    await check("Explicit Readback", () => candidate.verify_process_readback());
    const d3d12 = await check("D3D12 guest feature levels", () => candidate.verify_d3d12_profile());
    if (d3d12.featureLevel >= 0xc000) {
      const { subgroupMinSize: lo, subgroupMaxSize: hi } = selectedAdapter;
      if (!features.includes("subgroups") || !requested.features.includes("subgroups")
          || !(lo >= 4 && hi >= lo && hi <= 128) || d3d12.waveMin !== 4 || d3d12.waveMax !== Math.max(32, hi)
          || d3d12.resourceBindingTier !== 2 || d3d12.shaderModel !== 0x60
          || d3d12.tiledResourcesTier < 2 || !d3d12.additionalTypedLoads || !d3d12.minMaxFilter
          || limits.maxTextureDimension2D < 16384 || requested.limits.maxTextureDimension2D < 16384) {
        throw Error(`D3D12 12.x profile exceeds the granted configuration: ${JSON.stringify(d3d12)}`);
      }
    }
    await check("D3D12 indirect execution", () => candidate.verify_d3d12(observer.phase));
    await check("DXGI queue presentation and DXCore budget", () => candidate.verify_queue_present());
    const { fenceSamples, overlaySamples } = await check("Shared queues, D3D11On12 and Direct2D overlays", () => verifySharedQueues(candidate));
    await check("Direct2D HWND and bottom-up HDC", async () => {
      const canvas = document.createElement("canvas");
      const output = document.createElement("canvas");
      canvas.width = canvas.height = output.width = output.height = 4;
      const ctx = output.getContext("2d", {willReadFrequently:true});
      await candidate.verify_d2d_window(canvas, () => {
        ctx.drawImage(canvas, 0, 0);
        const rgba = ctx.getImageData(0, 0, 4, 4).data;
        for (let i = 0; i < 16; ++i) {
          const pixel = String(rgba.subarray(i*4, i*4+4));
          if (pixel !== (i === 0 ? "0,0,255,255" : "255,0,0,255")) throw Error(`HWND at ${i}: ${pixel}`);
        }
      });
    });
    await check("Direct2D clipped effects and cache invalidation", () => candidate.verify_effects());
    const bitmapLevel = await check("Direct2D guest bitmap readback", async () => {
      const level = await candidate.verify_bitmap_readback();
      const best = [0xb000, 0xa100, 0xa000].find(l => profiles[l].supported);
      if (best ? level !== best : ![0x9300, 0x9200, 0x9100, 0].includes(level)) {
        throw Error(`Unexpected D2D backing feature level ${level}`);
      }
      return level;
    });
    if (!bitmapLevel) checks.at(-1).status = "unavailable";
    const d3d9on12Samples = await check("D3D9On12 surface handoff", async () => {
      const raw = await candidate.verify_d3d9on12(() => performance.now(), observer.phase);
      const samples = [];
      for (let i = 0; i < raw.length; i += 6) {
        const [size, checkoutUsP95, returnUsP95, fenceWaitMs, frameMs, textureUploadBytes] = raw.slice(i, i + 6);
        samples.push({ size, checkoutUsP95, returnUsP95, fenceWaitMs, frameMs, textureUploadBytes });
      }
      return samples;
    });
    const observations = await check("GPU read and continuation budgets", () => observer.finish());
    const on12Samples = await check("D3D11On12 wrapped resources", () =>
      [1000, 10000].map(iterations => {
        const [totalMs, p95Us, firstOverlayMs, warmOverlayMs] =
          candidate.measure_d3d11on12(() => performance.now(), iterations);
        return { iterations, totalMs, p95Us, firstOverlayMs, warmOverlayMs };
      }));
    for (const [level, revision1] of [[0xa000, false], [0xa100, true]]) {
      if (!profiles[level].supported) {
        checks.push({ name: `D3D10.${Number(revision1)} guest ABI`, status: "unavailable" });
        continue;
      }
      const canvas = document.createElement("canvas");
      canvas.width = canvas.height = 4;
      await check(`D3D10.${Number(revision1)} guest ABI`, () => candidate.verify_d3d10_guest_profile(canvas, revision1));
    }
    const drawAutoProfiles = Number(profiles[0xa000].supported) + 2 * Number(profiles[0xa100].supported);
    await check("D3D10 DrawAuto and unavailable guest profiles", async () => {
      const actual = await verifyD3d10DrawAuto(candidate);
      if (actual !== drawAutoProfiles) {
        throw Error(`D3D10 DrawAuto profile mask ${actual}, expected ${drawAutoProfiles}`);
      }
    });
    if (profiles[0xb000].supported) {
      await check("D3D11.0 guest execution", () => candidate.verify_d3d11_level_11_creation());
      const additionalFormats = !!profiles[0xb000].typedUavLoads;
      await check(
        additionalFormats ? "D3D11 core and additional typed UAV loads" : "D3D11 core typed UAV loads",
        () => candidate.verify_d3d11_typed_texture_uav_profile(additionalFormats),
      );
      if (!additionalFormats) checks.push({ name: "D3D11 additional typed UAV loads", status: "unavailable" });
    }
    if (profiles[0xb100].supported) {
      await check("D3D11.1 guest execution", () => candidate.verify_d3d11_level_11_1_creation());
      await check("D3D11.1 extended buffer UAVs", () => candidate.verify_d3d11_extended_uav_slots(false));
      await check("D3D11.1 extended typed UAVs", () => candidate.verify_d3d11_wide_typed_uavs(false, true));
      await check("D3D11.1 preraster UAVs", () => candidate.verify_d3d11_preraster_texture_uavs());
      await check("D3D11 unprotected video", () => candidate.verify_d3d11_shared_video_planes());
    }
    const level = profiles[0xb100].supported ? 0xb100 : 0xb000;
    if (profiles[level].defaultTextureMap) {
      await check("D3D11.3 default texture Map", () => candidate.verify_d3d11_mapped_texture_at_level(level));
    }
    if (profiles[level].tiledTier >= 2) {
      await check("Tiled attachments", () => candidate.verify_tiled_attachments());
      await check("Tiled texture sampling", () => candidate.verify_tiled_texture_sampling());
    }
    if (profiles[level].tiledTier >= 3) {
      await check("Tiled volume UAV aliases", () => candidate.verify_tiled_texture_uav_aliases());
    }
    for (const [name, available] of [
      ["D3D11.0 guest execution", profiles[0xb000].supported],
      ["D3D11.1 guest execution", profiles[0xb100].supported],
      ["D3D11.3 default texture Map", profiles[level].defaultTextureMap],
      ["Tiled attachments and sampling", profiles[level].tiledTier >= 2],
      ["Tiled volume UAV aliases", profiles[level].tiledTier >= 3],
      ["D3D12 ordered views", d3d12.orderedViews],
      ["D3D12 sample positions", d3d12.samplePositions],
      ["D3D12 16384 texture", d3d12.textureWidth >= 16384],
    ]) if (!available) checks.push({name, status: "unavailable"});
    if (errors.length) throw Error("WebGPU or JavaScript reported errors");
    return {
      browser,
      adapter: selectedAdapter,
      requested, observations, atlasUploads: observer.atlas, webCodecs, bitmapLevel, features, limits, profiles, d3d12, checks, fenceSamples, overlaySamples, on12Samples, d3d9on12Samples, scenarios: [],
    };
  } finally {
    observer.restore();
    candidate.free();
  }
}

try {
  await report("/result", { data: await Promise.race([run(), uncaught]) });
} catch (error) {
  await report("/result", { error: String(error), stack: error?.stack, checks, errors });
}
