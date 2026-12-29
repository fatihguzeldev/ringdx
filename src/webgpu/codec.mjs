// Host entry point for unprotected, whole-access-unit work. Supplying a
// device-lifetime AbortSignal invalidates both running and queued operations.
// No codec worker exists until the first explicit probe or request.
export class CodecBridge {
  #worker;
  #generation = 0;
  #next = 1;
  #pending = new Map();
  #loss;
  #epoch = new AbortController();

  constructor(loss) {
    this.#loss = loss;
    loss?.addEventListener("abort", () => this.reset(loss.reason), { once: true });
  }

  reset(reason = new DOMException("Video session reset", "AbortError")) {
    this.#generation++;
    const old = this.#epoch;
    this.#epoch = new AbortController();
    this.#worker?.terminate();
    this.#worker = undefined;
    const records = Array.from(this.#pending.values());
    this.#pending.clear();
    for (const { reject } of records) reject(reason);
    old.abort(reason);
  }

  probe(config) { return this.#request("probe", config, []); }
  decode(config, packets) { return this.#request("decode", config, packets); }
  // Ownership transfers on admission. Encoded packets are returned only
  // after all expected timestamps have been produced and flush succeeds.
  encode(config, frames) { return this.#request("encode", config, frames); }

  // The processor resolves with one owned VideoFrame per decoded timestamp
  // after the GPU fence retires. A reset may occur while it is waiting, even
  // with no outstanding codec request. Never feed late frames to a new epoch.
  async transcode(source, packets, destination, process) {
    const { signal } = this.#epoch;
    const target = structuredClone(destination ?? null);
    const decoded = await this.#request("decode", source, packets, target);
    signal.throwIfAborted();
    const timestamps = decoded.map(frame => frame.timestamp);
    const finish = async () => {
      const frames = await process(decoded, signal);
      try {
        signal.throwIfAborted();
        if (!Array.isArray(frames) || frames.length !== timestamps.length ||
            timestamps.some((time, i) => frames[i]?.timestamp !== time))
          throw new DOMException("Unexpected processed video sequence", "DataError");
        const encoded = await this.encode(target, frames);
        signal.throwIfAborted();
        return encoded;
      } finally {
        if (Array.isArray(frames)) for (const frame of frames) frame?.close?.();
      }
    };
    let abort;
    const cancelled = new Promise((_, reject) => {
      abort = () => reject(signal.reason);
      signal.addEventListener("abort", abort, { once: true });
    });
    try {
      return await Promise.race([finish(), cancelled]);
    } finally {
      signal.removeEventListener("abort", abort);
    }
  }

  async #request(method, config, input, destination) {
    this.#loss?.throwIfAborted();
    if (!this.#worker) {
      const worker = new Worker(new URL("./codec_worker.mjs", import.meta.url), { type: "module" });
      worker.onmessage = ({ data }) => {
        if (data.generation !== this.#generation || worker !== this.#worker) return;
        const record = this.#pending.get(data.id);
        if (!record) return;
        if (data.failure) {
          const { name, message } = data.failure;
          this.reset(new DOMException(message, name));
          return;
        }
        this.#pending.delete(data.id);
        record.resolve(data.output);
      };
      worker.onerror = worker.onmessageerror = event => {
        if (worker !== this.#worker) return;
        this.reset(new DOMException(event.message || "Video worker unavailable", "OperationError"));
      };
      this.#worker = worker;
    }
    const id = this.#next++;
    return new Promise((resolve, reject) => {
      this.#pending.set(id, { resolve, reject });
      try {
        const transfer = method === "encode" ? input : [];
        this.#worker.postMessage({ method, config, input, destination, id, generation: this.#generation }, transfer);
      } catch (error) {
        this.#pending.delete(id);
        reject(error);
      }
    });
  }
}
