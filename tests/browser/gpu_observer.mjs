// Observe the browser boundary independently of the renderer's own statistics.
// A completion notification alone is not a data-dependent continuation.
export function observeGpu() {
  const records = [];
  const proto = GPUBuffer.prototype, queue = GPUQueue.prototype;
  const { mapAsync, getMappedRange } = proto;
  const { onSubmittedWorkDone, submit } = queue;
  const { beginComputePass } = GPUCommandEncoder.prototype;
  const { dispatchWorkgroups } = GPUComputePassEncoder.prototype;
  const placements = new WeakMap();
  const atlas = { passes: 0, dispatches: 0, largestBatch: 0 };
  GPUCommandEncoder.prototype.beginComputePass = function (desc) {
    const pass = beginComputePass.apply(this, arguments);
    if (desc?.label === "Direct3D atlas placements") {
      placements.set(pass, 0);
      atlas.passes++;
    }
    return pass;
  };
  GPUComputePassEncoder.prototype.dispatchWorkgroups = function () {
    const count = placements.get(this);
    if (count !== undefined) {
      placements.set(this, count + 1);
      atlas.dispatches++;
      atlas.largestBatch = Math.max(atlas.largestBatch, count + 1);
    }
    return dispatchWorkgroups.apply(this, arguments);
  };
  let active;
  const completed = new WeakSet();
  function phase(name) {
    if (!name) {
      active = undefined;
      return;
    }
    active = { name, mapReads: 0, readBytes: 0, ranges: 0, completions: 0, submissions: 0, continuations: 0 };
    records.push(active);
    return active;
  }
  proto.mapAsync = function (mode, offset = 0, size = this.size - offset) {
    if (active && (mode & GPUMapMode.READ)) {
      active.mapReads++;
      active.readBytes += size;
    }
    return mapAsync.apply(this, arguments);
  };
  proto.getMappedRange = function () {
    if (active && (this.usage & GPUBufferUsage.MAP_READ)) active.ranges++;
    return getMappedRange.apply(this, arguments);
  };
  queue.onSubmittedWorkDone = function () {
    const observed = active;
    const done = onSubmittedWorkDone.call(this);
    if (observed) {
      observed.completions++;
      done.then(() => completed.add(observed), () => {});
    }
    return done;
  };
  queue.submit = function () {
    if (active) {
      if (active.ranges || completed.has(active)) active.continuations++;
      active.submissions++;
    }
    return submit.apply(this, arguments);
  };
  const clean = r => !r.mapReads && !r.ranges && !r.continuations;
  return {
    phase,
    atlas,
    async controls(device) {
      const counter = device.createBuffer({size: 4, usage: GPUBufferUsage.MAP_READ | GPUBufferUsage.COPY_DST});
      try {
        device.queue.writeBuffer(counter, 0, new Uint32Array([7]));
        const read = phase("control-count");
        await counter.mapAsync(GPUMapMode.READ);
        const value = new Uint32Array(counter.getMappedRange())[0];
        counter.unmap();
        if (value !== 7 || clean(read) || read.readBytes !== 4 || read.continuations) {
          throw Error("GPU counter control was not isolated");
        }
        const progress = phase("control-host");
        await device.queue.onSubmittedWorkDone();
        // A host decision based on progress but without any mapped words.
        if (progress.completions) {
          device.queue.submit([]);
        }
        if (clean(progress) || progress.mapReads || progress.submissions !== 1) {
          throw Error("Host continuation control was not isolated");
        }
      } finally {
        phase(null);
        counter.destroy();
      }
    },
    finish() {
      // The indexed texture fixture has contiguous runs of at least 128 planes.
      // One pass per plane can exhaust the native command queue before submit.
      if (atlas.largestBatch < 128) {
        throw Error("Expected batched atlas uploads " + JSON.stringify(atlas));
      }
      for (const [name, count] of [["unmapped", 1], ["roots", 2], ["draw-roots", 3], ["indirect", 8], ["returned", 4], ["cpu", 4], ["handoff", 8], ["patch", 4]]) {
        const rows = records.filter(r => r.name === name);
        if (rows.length !== count || rows.some(r => !clean(r))) {
          throw Error("Unexpected GPU observation " + JSON.stringify({name, rows}));
        }
      }
      for (const [name, count, bytes] of [
        ["persistent", 2, 16],
        ["root-read", 2, 16],
        ["draw-read", 3, 1536],
        ["pixels", 18],
        ["lock", 4, 76],
      ]) {
        const rows = records.filter(r => r.name === name);
        if (rows.length !== count || rows.some(r => r.mapReads !== 1 || r.ranges !== 1 || !r.readBytes || (bytes && r.readBytes !== bytes))) {
          throw Error("Missing explicit observation " + JSON.stringify({name, rows}));
        }
      }
      return records;
    },
    restore() {
      GPUCommandEncoder.prototype.beginComputePass = beginComputePass;
      GPUComputePassEncoder.prototype.dispatchWorkgroups = dispatchWorkgroups;
      Object.assign(proto, { mapAsync, getMappedRange });
      Object.assign(queue, { onSubmittedWorkDone, submit });
    },
  };
}
