export type Handle = bigint;

export interface DirectDrawRequest {
  op: string;
  [field: string]: unknown;
}

export interface Direct3dRequest {
  kind: string;
  [field: string]: unknown;
}

export interface GraphicsResponse {
  kind: string;
  value?: unknown;
  [field: string]: unknown;
}

export interface PixelData {
  bytes: Uint8Array;
  pitch: number;
}

export interface SessionStatistics {
  submittedBatches: bigint;
  uploads: bigint;
  uploadBytes: bigint;
  bufferUploads: bigint;
  bufferUploadBytes: bigint;
  blits: bigint;
  draws: bigint;
  clears: bigint;
  presents: bigint;
  readbacks: bigint;
}

export interface BrowserSession {
  /**
   * Dispatch a normalized guest operation. An explicit GPU-to-CPU mapping may
   * suspend the caller by returning a promise.
   */
  dispatchDirectDraw(request: DirectDrawRequest): GraphicsResponse | Promise<GraphicsResponse>;
  dispatchDirect3d(request: Direct3dRequest): GraphicsResponse;
  flush(): void;
  stats(): SessionStatistics;
  readbackSurface(handle: Handle): Promise<PixelData>;
  free(): void;
}

export type WasmSource = RequestInfo | URL | Response | BufferSource | WebAssembly.Module;

export interface SessionOptions {
  /** A caller-supplied wasm source, such as a URL resolved by a bundler. */
  wasm?: WasmSource | Promise<WasmSource>;
}

/** Creates an independent graphics session on the current browser thread or worker. */
export function createSession(
  canvas?: HTMLCanvasElement | OffscreenCanvas | null,
  options?: SessionOptions,
): Promise<BrowserSession>;
