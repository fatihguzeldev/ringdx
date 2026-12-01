// Alternate which implementation goes first. CPU timing ends at submit, and
// queue completion is timed independently. GPU timestamps use a separate run.
export async function pairedFrames({
  paths,
  warm,
  samples,
  prepare,
  frame,
  submit,
  counterNames,
}) {
  const rows = [[], []],
    candidate = paths[1];
  let before, pipelines;
  for (let i = 0; i < warm + samples; i++) {
    if (i === warm) {
      before = candidate.stats();
      pipelines = candidate.cached_pipelines?.();
    }
    for (const j of [i % 2, 1 - (i % 2)]) {
      const p = paths[j];
      prepare?.(p, i);
      const t0 = performance.now();
      frame(p, i);
      const t1 = performance.now();
      submit(p);
      const t2 = performance.now();
      await p.wait();
      const t3 = performance.now();
      if (i >= warm)
        rows[j].push([t1 - t0, t2 - t1, t3 - t2, t3 - t0, t2 - t0]);
    }
  }
  const stats = Object.fromEntries(
    Array.from(candidate.stats(), (n, i) => {
      const delta = n - before[i];
      return [
        counterNames[i],
        delta <= BigInt(Number.MAX_SAFE_INTEGER)
          ? Number(delta)
          : delta.toString(),
      ];
    }),
  );
  if (pipelines !== undefined) {
    stats.cachedPipelinesBefore = pipelines;
    stats.cachedPipelinesAfter = candidate.cached_pipelines();
  }
  return { rows, stats };
}

export async function pairedGpu(
  { paths, warm, samples, prepare, frame, submit, computeGpu },
  timer,
) {
  const gpu = [[], []];
  if (timer) {
    for (let i = 0; i < warm + samples; i++) {
      for (const j of [i % 2, 1 - (i % 2)]) {
        prepare?.(paths[j], warm + samples + i);
        const extra = computeGpu && {};
        const ms = await timer(() => {
          frame(paths[j], i);
          submit(paths[j]);
        }, undefined, extra);
        if (ms === null) throw Error("missing render pass timestamp");
        if (i >= warm) {
          gpu[j].push(ms);
          if (computeGpu) computeGpu[j].push(extra.computeMs);
        }
      }
    }
  }
  return gpu;
}
