export async function verifySharedQueues(probe) {
  const counts = [0, 0, 0];
  const hooks = [
    [GPUBuffer.prototype, "mapAsync"],
    [GPUQueue.prototype, "onSubmittedWorkDone"],
    [GPUQueue.prototype, "submit"],
  ];
  const restore = [];
  try {
    hooks.forEach(([owner, method], index) => {
      const original = owner[method];
      owner[method] = function (...args) {
        counts[index]++;
        return original.apply(this, args);
      };
      restore.push(() => { owner[method] = original; });
    });
    const counters = () => counts;
    await probe.verify_shared_queues(counters);
    await probe.verify_d3d11on12(counters);
    const maps = () => counts[0], completions = () => counts[1];
    await probe.verify_d3d11_4(maps, completions);
    const samples = [];
    for (const fanout of [1, 16, 1024]) {
      const [setupMs, enqueueUsP95, stallMsP95, callbacks] =
        await probe.measure_d3d11_4(fanout, () => performance.now(), completions);
      samples.push({ fanout, setupMs, enqueueUsP95, stallMsP95, callbacks });
    }
    return samples;
  } finally {
    for (const undo of restore) undo();
  }
}
