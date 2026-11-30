export type Handle = bigint;

export interface DirectDrawRequest {
  op: string;
  [field: string]: unknown;
}

export interface Direct3dRequest {
  kind: string;
  [field: string]: unknown;
}

export interface Direct3dDeviceRequest {
  op: string;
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
  programPipelineBuilds: bigint;
  programBindGroupBuilds: bigint;
  programRenderPasses: bigint;
  blits: bigint;
  draws: bigint;
  clears: bigint;
  presents: bigint;
  queuedPresents: bigint;
  readbacks: bigint;
  readbackBytes: bigint;
  resolveBytes: bigint;
  liveResourceBytes: bigint;
}

export interface BrowserSession {
  /**
   * Dispatch a normalized guest operation. An explicit GPU-to-CPU mapping may
   * suspend the caller by returning a promise.
   */
  dispatchDirectDraw(request: DirectDrawRequest): GraphicsResponse | Promise<GraphicsResponse>;
  dispatchDirect3d(request: Direct3dRequest): GraphicsResponse;
  /** Dispatches a Direct3D 8, 9 or 9Ex operation from the specified caller thread (default 0). */
  dispatchDirect3dDevice(request: Direct3dDeviceRequest, callerThread?: number): GraphicsResponse | Promise<GraphicsResponse>;
  flush(): void;
  stats(): SessionStatistics;
  readbackSurface(handle: Handle): Promise<PixelData>;
  readbackDeviceSurface(device: Handle, surface: Handle, level: number): Promise<PixelData>;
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
