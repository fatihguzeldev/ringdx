export type Direct3dVersion = "d3d8" | "d3d9" | "d3d9_ex";
export type NativeStruct = "presentation" | "creation" | "displayMode" | "displayModeEx" |
  "displayModeFilter" | "adapterIdentifier" | "caps" | "luid";
export type NativeFields = Record<string, number | bigint | Uint8Array>;
export interface Presentation {
  width: number;
  height: number;
  format: string;
  back_buffer_count?: number;
  sample_count?: number;
  sample_quality?: number;
  swap_effect: "discard" | "flip" | "copy" | "copy_vsync" | "flip_ex";
  windowed: boolean;
  device_window?: bigint | null;
  interval?: number;
  flags?: number;
  refresh_hz?: number;
  depth?: string | null;
}
export interface CreationParameters {
  adapter: number;
  device_type: number;
  focus_window: bigint | null;
  behavior_flags: number;
}
export interface DisplayMode {
  format: string;
  size?: number;
  width?: number;
  height?: number;
  refresh_hz?: number;
  scanline_ordering?: "unknown" | "progressive" | "interlaced";
}
export interface AdapterIdentifier {
  driver: string;
  description: string;
  device_name?: string;
  device_id: number;
  vendor_id: number;
  driver_version?: bigint;
  device_identifier?: ArrayLike<number>;
}
export interface Caps {
  max_extent: number;
  max_streams: number;
  max_render_targets: number;
  max_user_clip_planes: number;
  max_point_size: number;
  max_vertex_constants: number;
  vertex_shader_version: number;
  pixel_shader_version: number;
  alpha_palette: boolean;
  post_blend_srgb_convert: boolean;
}
export interface Direct3dAbi {
  readonly sizes: Readonly<Partial<Record<NativeStruct, number>>>;
  read(name: NativeStruct, bytes: ArrayBufferView): NativeFields;
  write(name: NativeStruct, bytes: ArrayBufferView, values: NativeFields): void;
  readPresentation(bytes: ArrayBufferView, windowDefaults?: Partial<Pick<Presentation, "width" | "height" | "format">>): Presentation;
  writePresentation(bytes: ArrayBufferView, presentation: Presentation): void;
  readCreation(bytes: ArrayBufferView): CreationParameters;
  writeCreation(bytes: ArrayBufferView, creation: CreationParameters): void;
  readMode(name: "displayMode" | "displayModeEx" | "displayModeFilter", bytes: ArrayBufferView): DisplayMode;
  writeMode(name: "displayMode" | "displayModeEx" | "displayModeFilter", bytes: ArrayBufferView, mode: DisplayMode): void;
  writeCaps(bytes: ArrayBufferView, caps: Caps, adapter?: number, deviceType?: number): void;
  writeAdapterIdentifier(bytes: ArrayBufferView, identifier: AdapterIdentifier): void;
}
export function createDirect3dAbi(version: Direct3dVersion, pointerSize: 4 | 8): Direct3dAbi;
