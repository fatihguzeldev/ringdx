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
    await probe.verify_shared_queues(() => counts);
  } finally {
    for (const undo of restore) undo();
  }
}
