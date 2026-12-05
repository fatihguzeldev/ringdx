export async function verifyD3d10DrawAuto(probe) {
  const maps = GPUBuffer.prototype.mapAsync;
  const completion = GPUQueue.prototype.onSubmittedWorkDone;
  const copy = GPUCommandEncoder.prototype.copyBufferToBuffer;
  let mapRequests = 0;
  let completionRequests = 0;
  let packets = 0;
  let largestScratch = 0;
  GPUBuffer.prototype.mapAsync = function (...args) {
    mapRequests++;
    return maps.apply(this, args);
  };
  GPUQueue.prototype.onSubmittedWorkDone = function (...args) {
    completionRequests++;
    return completion.apply(this, args);
  };
  GPUCommandEncoder.prototype.copyBufferToBuffer = function (source, offset, destination, ...rest) {
    if (source.label === "Direct3D DrawAuto arguments" && destination.label === "Direct3D resident raster control") {
      packets++;
      largestScratch = Math.max(largestScratch, destination.size);
    }
    return copy.call(this, source, offset, destination, ...rest);
  };
  try {
    return await probe.verify_d3d10_draw_auto(() => [mapRequests, completionRequests, packets, largestScratch]);
  } finally {
    GPUBuffer.prototype.mapAsync = maps;
    GPUQueue.prototype.onSubmittedWorkDone = completion;
    GPUCommandEncoder.prototype.copyBufferToBuffer = copy;
  }
}
