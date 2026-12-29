import init, { setup } from "./generated/browser_fixture.js";

async function run() {
  await init();
  const devices = [];
  const request = GPUAdapter.prototype.requestDevice;
  const pop = GPUDevice.prototype.popErrorScope;
  const map = GPUBuffer.prototype.mapAsync;
  const maps = new Set();
  let testing = false, inject = false, pops = 0;
  const late = Promise.withResolvers();
  const trace = [];
  GPUAdapter.prototype.requestDevice = async function (...args) {
    const device = await request.apply(this, args);
    devices.push(device);
    return device;
  };
  GPUDevice.prototype.popErrorScope = function () {
    const result = pop.call(this);
    if (inject && ++pops === 2) {
      inject = false;
      return result.then(error => {
        if (error) throw error;
        trace.push("injected OOM after allocation");
        return new GPUOutOfMemoryError("resize control");
      });
    }
    return result;
  };
  GPUBuffer.prototype.mapAsync = function (...args) {
    const pending = map.apply(this, args);
    if (!testing) return pending;
    if (maps.has(this)) throw Error("reused in-flight map");
    maps.add(this);
    return pending.then(() => late.promise);
  };
  try {
    const canvas = () => document.createElement("canvas");
    const old = await setup(canvas());
    const device = devices.at(-1);
    await old.verify_transfer_retirement(async phase => {
      trace.push(phase);
      if (phase === "resize") inject = true;
      if (phase === "begin") testing = true;
      if (phase === "destroy") {
        testing = false;
        if (maps.size !== 2) throw Error("expected two distinct transfers, got " + maps.size);
        device.destroy();
        await device.lost;
        await new Promise(resolve => setTimeout(resolve, 0));
      }
    });
    const replacement = await setup(canvas());
    if (device === devices.at(-1)) throw Error("no fresh device");
    await replacement.verify_copy_replay();
    trace.push("replacement before release");
    late.resolve();
    await new Promise(resolve => setTimeout(resolve, 0));
    await replacement.verify_copy_replay();
    trace.push("replacement after release");
    return {browser: navigator.userAgent, scenarios: [], trace, transfers: [...maps].map(b => b.size)};
  } finally {
    late.resolve();
    GPUAdapter.prototype.requestDevice = request;
    GPUDevice.prototype.popErrorScope = pop;
    GPUBuffer.prototype.mapAsync = map;
  }
}

try {
  const data = await run();
  await fetch("/result", {method: "POST", body: JSON.stringify({data})});
} catch (error) {
  await fetch("/result", {method: "POST", body: JSON.stringify({error: String(error), stack: error.stack})});
}
