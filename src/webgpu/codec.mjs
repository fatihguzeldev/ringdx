// Host entry point for unprotected, whole-access-unit work. Supplying a
// device-lifetime AbortSignal invalidates both running and queued operations.
// No codec worker exists until the first explicit probe or request.
export class CodecBridge {
  #worker;
  #generation = 0;
  #next = 1;
  #pending = new Map();
  #loss;

  constructor(loss) {
    this.#loss = loss;
    loss?.addEventListener("abort", () => this.reset(loss.reason), { once: true });
  }

  reset(reason = new DOMException("Video session reset", "AbortError")) {
    this.#generation++;
    this.#worker?.terminate();
    this.#worker = undefined;
    const records = Array.from(this.#pending.values());
    this.#pending.clear();
    for (const { reject } of records) reject(reason);
  }

  probe(config) { return this.#request("probe", config, []); }
  decode(config, packets) { return this.#request("decode", config, packets); }
  // Ownership transfers on admission. Encoded packets are returned only
  // after all expected timestamps have been produced and flush succeeds.
  encode(config, frames) { return this.#request("encode", config, frames, frames); }

  async #request(method, config, input, transfer = []) {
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
        this.#worker.postMessage({ method, config, input, id, generation: this.#generation }, transfer);
      } catch (error) {
        this.#pending.delete(id);
        reject(error);
      }
    });
  }
}
