// Windows d3d8types/d3d9types use pack(4) on x86 and the native alignment on x64.
const INVALID_CALL = 0x8876086c;
const NOT_AVAILABLE = 0x8876086a;
function fail(message, hresult = INVALID_CALL) {
  throw Object.assign(new RangeError(message), { hresult });
}
const formats = new Map([
  [0, "unknown"], [20, "bgr24"], [21, "argb8888"], [22, "xrgb8888"], [23, "rgb565"],
  [24, "rgb555"], [25, "argb1555"], [26, "argb4444"], [32, "rgba8888"], [41, "indexed8"],
  [70, "depth16_lockable"], [71, "depth32"], [75, "depth24_stencil8"], [80, "depth16"],
  [82, "depth32_float_lockable"], [84, "depth32_lockable"], [85, "stencil8_lockable"], [118, "a1"],
]);
const swapEffects = { discard: 1, flip: 2, copy: 3, copy_vsync: 4, flip_ex: 5 };
const orders = ["unknown", "progressive", "interlaced"];
const formatName = value => formats.get(value) ?? fail("unsupported D3DFORMAT", NOT_AVAILABLE);
const formatValue = name => {
  for (const [value, candidate] of formats) if (candidate === name) return value;
  fail("unsupported D3DFORMAT", NOT_AVAILABLE);
};
const u32 = names => names.split(/\s+/).filter(Boolean).map(name => [name, "u32"]);
const capFields = [
  ...u32(`DeviceType AdapterOrdinal Caps Caps2 Caps3 PresentationIntervals CursorCaps DevCaps
    PrimitiveMiscCaps RasterCaps ZCmpCaps SrcBlendCaps DestBlendCaps AlphaCmpCaps ShadeCaps TextureCaps
    TextureFilterCaps CubeTextureFilterCaps VolumeTextureFilterCaps TextureAddressCaps VolumeTextureAddressCaps
    LineCaps MaxTextureWidth MaxTextureHeight MaxVolumeExtent MaxTextureRepeat MaxTextureAspectRatio MaxAnisotropy`),
  ...["MaxVertexW", "GuardBandLeft", "GuardBandTop", "GuardBandRight", "GuardBandBottom", "ExtentsAdjust"].map(name => [name, "f32"]),
  ...u32(`StencilCaps FVFCaps TextureOpCaps MaxTextureBlendStages MaxSimultaneousTextures VertexProcessingCaps
    MaxActiveLights MaxUserClipPlanes MaxVertexBlendMatrices MaxVertexBlendMatrixIndex`),
  ["MaxPointSize", "f32"],
  ...u32("MaxPrimitiveCount MaxVertexIndex MaxStreams MaxStreamStride VertexShaderVersion MaxVertexShaderConst PixelShaderVersion"),
];
const caps9 = [
  ["PixelShader1xMaxValue", "f32"], ["DevCaps2", "u32"], ["MaxNpatchTessellationLevel", "f32"],
  ...u32("Reserved5 MasterAdapterOrdinal AdapterOrdinalInGroup NumberOfAdaptersInGroup DeclTypes NumSimultaneousRTs StretchRectFilterCaps"),
  ...["VS20Caps", "PS20Caps"].flatMap(shader => ["Caps", "DynamicFlowControlDepth", "NumTemps", "StaticFlowControlDepth",
    ...(shader === "PS20Caps" ? ["NumInstructionSlots"] : [])].map(field => [`${shader}.${field}`, field === "Caps" ? "u32" : "i32"])),
  ...u32("VertexTextureFilterCaps MaxVShaderInstructionsExecuted MaxPShaderInstructionsExecuted MaxVertexShader30InstructionSlots MaxPixelShader30InstructionSlots"),
];

function layout(fields, pointerSize) {
  const align = (n, a) => Math.ceil(n / a) * a;
  let size = 0, alignment = 1;
  const members = fields.map(([name, type]) => {
    const width = typeof type === "number" ? type : type === "ptr" ? pointerSize : type === "i64" ? 8 : 4;
    const a = typeof type === "number" ? (name === "DeviceIdentifier" ? 4 : 1) : Math.min(pointerSize, width);
    size = align(size, a);
    const offset = size;
    size += width;
    alignment = Math.max(alignment, a);
    return { name, type, offset, width };
  });
  return { size: align(size, alignment), members };
}

function storage(target, size) {
  if (!ArrayBuffer.isView(target) || target.byteLength < size) fail("guest structure span is too short");
  return new DataView(target.buffer, target.byteOffset, size);
}

function readField(view, {type, offset, width}) {
  if (typeof type === "number") return new Uint8Array(view.buffer, view.byteOffset + offset, width).slice();
  if (type === "ptr") return width === 8 ? view.getBigUint64(offset, true) : BigInt(view.getUint32(offset, true));
  if (type === "i64") return view.getBigInt64(offset, true);
  if (type === "f32") return view.getFloat32(offset, true);
  return type === "i32" ? view.getInt32(offset, true) : view.getUint32(offset, true);
}

function writeField(view, {name, type, offset, width}, value) {
  if (typeof type === "number") {
    if (!(value instanceof Uint8Array) || value.length !== width) fail(`${name} needs ${width} bytes`);
    new Uint8Array(view.buffer, offset, width).set(value);
  } else if (type === "ptr" || type === "i64") {
    if (typeof value !== "bigint" || (type === "ptr" ? BigInt.asUintN(width * 8, value) : BigInt.asIntN(64, value)) !== value)
      fail(`${name} is outside its native integer range`);
    if (type === "i64") view.setBigInt64(offset, value, true);
    else if (width === 8) view.setBigUint64(offset, value, true);
    else view.setUint32(offset, Number(value), true);
  } else if (type === "f32") {
    if (typeof value !== "number") fail(`${name} must be a number`);
    view.setFloat32(offset, value, true);
  } else {
    const signed = type === "i32";
    if (!Number.isInteger(value) || value < (signed ? -0x80000000 : 0) || value > (signed ? 0x7fffffff : 0xffffffff))
      fail(`${name} is outside its native integer range`);
    if (signed) view.setInt32(offset, value, true);
    else view.setUint32(offset, value, true);
  }
}

function ascii(text, width) {
  if (typeof text !== "string" || !/^[\x20-\x7e]*$/.test(text) || text.length >= width)
    fail("adapter identifier must fit its NUL-terminated native string");
  const bytes = new Uint8Array(width);
  for (let i = 0; i < text.length; i++) bytes[i] = text.charCodeAt(i);
  return bytes;
}

export function createDirect3dAbi(version, pointerSize) {
  if (!["d3d8", "d3d9", "d3d9_ex"].includes(version) || ![4, 8].includes(pointerSize))
    fail("expected a Direct3D version and 4- or 8-byte guest pointers");
  const eight = version === "d3d8", ex = version === "d3d9_ex";
  const interval = eight ? "FullScreen_PresentationInterval" : "PresentationInterval";
  const mode = u32("Width Height RefreshRate Format");
  const definitions = {
    presentation: [
      ...u32("BackBufferWidth BackBufferHeight BackBufferFormat BackBufferCount MultiSampleType"),
      ...u32(eight ? "" : "MultiSampleQuality"), ["SwapEffect", "u32"], ["hDeviceWindow", "ptr"],
      ...u32(`Windowed EnableAutoDepthStencil AutoDepthStencilFormat Flags FullScreen_RefreshRateInHz ${interval}`),
    ],
    creation: [...u32("AdapterOrdinal DeviceType"), ["hFocusWindow", "ptr"], ["BehaviorFlags", "u32"]],
    displayMode: mode,
    adapterIdentifier: [
      ["Driver", 512], ["Description", 512], ...(eight ? [] : [["DeviceName", 32]]),
      ["DriverVersion", "i64"], ...u32("VendorId DeviceId SubSysId Revision"), ["DeviceIdentifier", 16], ["WHQLLevel", "u32"],
    ],
    caps: [...capFields, ...(eight ? [["MaxPixelShaderValue", "f32"]] : caps9)],
    ...(ex ? {
      displayModeEx: [["Size", "u32"], ...mode, ["ScanLineOrdering", "u32"]],
      displayModeFilter: u32("Size Format ScanLineOrdering"),
      luid: [["LowPart", "u32"], ["HighPart", "i32"]],
    } : {}),
  };
  const structs = Object.fromEntries(Object.entries(definitions).map(([name, fields]) => [name, layout(fields, pointerSize)]));
  const sizes = Object.freeze(Object.fromEntries(Object.entries(structs).map(([name, def]) => [name, def.size])));
  function definition(name) {
    if (!Object.hasOwn(structs, name)) fail("unknown structure for this version");
    return structs[name];
  }
  function read(name, bytes) {
    const {size, members} = definition(name);
    const view = storage(bytes, size);
    if (members[0].name === "Size" && view.getUint32(0, true) !== size) fail("invalid native Size");
    return Object.fromEntries(members.map(field => [field.name, readField(view, field)]));
  }
  function write(name, bytes, values) {
    const {size, members} = definition(name);
    const destination = storage(bytes, size);
    const scratch = new DataView(new ArrayBuffer(size));
    const assigned = new Set(Object.keys(values));
    for (const field of members) {
      if (field.name === "Size" && values.Size !== undefined && values.Size !== size) fail("invalid native Size");
      const value = values[field.name] ?? (field.name === "Size" ? size : undefined);
      if (value !== undefined) writeField(scratch, field, value);
      assigned.delete(field.name);
    }
    if (assigned.size) fail(`unknown native field ${assigned.values().next().value}`);
    new Uint8Array(destination.buffer, destination.byteOffset, size).set(new Uint8Array(scratch.buffer));
  }

  return {
    sizes, read, write,
    readPresentation(bytes, defaults = {}) {
      const p = read("presentation", bytes);
      const windowed = p.Windowed !== 0;
      const format = formatName(p.BackBufferFormat);
      const swap = Object.keys(swapEffects).find(key => swapEffects[key] === p.SwapEffect);
      if (!swap || (swap === "flip_ex" && !ex) || (swap === "copy_vsync" && !eight) || p.MultiSampleType === 1)
        fail("unavailable swap or multisample type", NOT_AVAILABLE);
      if (format === "unknown" && (!windowed || !defaults.format)) fail("a windowed default needs the current display format");
      return {
        width: windowed && !p.BackBufferWidth ? defaults.width ?? 0 : p.BackBufferWidth,
        height: windowed && !p.BackBufferHeight ? defaults.height ?? 0 : p.BackBufferHeight,
        format: format === "unknown" ? defaults.format : format, back_buffer_count: p.BackBufferCount || 1,
        sample_count: p.MultiSampleType || 1, sample_quality: p.MultiSampleQuality ?? 0, swap_effect: swap,
        device_window: p.hDeviceWindow || null, windowed, flags: p.Flags, refresh_hz: p.FullScreen_RefreshRateInHz,
        depth: p.EnableAutoDepthStencil ? formatName(p.AutoDepthStencilFormat) : null, interval: p[interval],
      };
    },
    writePresentation(bytes, p) {
      const swap = swapEffects[p.swap_effect];
      if (!Object.hasOwn(swapEffects, p.swap_effect) || (p.swap_effect === "copy_vsync" && !eight) || (p.swap_effect === "flip_ex" && !ex))
        fail("unavailable swap effect", NOT_AVAILABLE);
      write("presentation", bytes, {
        BackBufferWidth: p.width, BackBufferHeight: p.height, BackBufferFormat: formatValue(p.format),
        BackBufferCount: p.back_buffer_count, MultiSampleType: p.sample_count === 1 ? 0 : p.sample_count,
        ...(eight ? {} : { MultiSampleQuality: p.sample_quality }), SwapEffect: swap, hDeviceWindow: p.device_window ?? 0n,
        Windowed: Number(p.windowed), EnableAutoDepthStencil: Number(p.depth != null),
        AutoDepthStencilFormat: p.depth ? formatValue(p.depth) : 0, Flags: p.flags, FullScreen_RefreshRateInHz: p.refresh_hz,
        [interval]: p.interval,
      });
    },
    readCreation(bytes) {
      const p = read("creation", bytes);
      return { adapter: p.AdapterOrdinal, device_type: p.DeviceType, focus_window: p.hFocusWindow || null, behavior_flags: p.BehaviorFlags };
    },
    writeCreation(bytes, p) {
      write("creation", bytes, { AdapterOrdinal: p.adapter, DeviceType: p.device_type,
        hFocusWindow: p.focus_window ?? 0n, BehaviorFlags: p.behavior_flags });
    },
    readMode(name, bytes) {
      if (!["displayMode", "displayModeEx", "displayModeFilter"].includes(name)) fail("expected display mode");
      const p = read(name, bytes);
      const scan = p.Size === undefined ? {} : { size: p.Size, scanline_ordering: orders[p.ScanLineOrdering] ?? fail("unknown scanline order") };
      const extent = p.Width === undefined ? {} : { width: p.Width, height: p.Height, refresh_hz: p.RefreshRate };
      return { ...scan, ...extent, format: formatName(p.Format) };
    },
    writeMode(name, bytes, p) {
      if (!["displayMode", "displayModeEx", "displayModeFilter"].includes(name)) fail("expected display mode");
      if (name !== "displayMode" && storage(bytes, definition(name).size).getUint32(0, true) !== sizes[name]) fail("invalid native Size");
      const scan = name === "displayMode" ? {} : { Size: p.size, ScanLineOrdering: orders.indexOf(p.scanline_ordering) };
      const extent = name === "displayModeFilter" ? {} : { Width: p.width, Height: p.height, RefreshRate: p.refresh_hz };
      write(name, bytes, {...scan, ...extent, Format: formatValue(p.format)});
    },
    writeAdapterIdentifier(bytes, id) {
      write("adapterIdentifier", bytes, {
        Driver: ascii(id.driver, 512), Description: ascii(id.description, 512),
        ...(eight ? {} : { DeviceName: ascii(id.device_name, 32) }),
        DriverVersion: id.driver_version, VendorId: id.vendor_id, DeviceId: id.device_id,
        DeviceIdentifier: id.device_identifier && Uint8Array.from(id.device_identifier),
      });
    },
    writeCaps(bytes, caps, adapter = 0, deviceType = 1) {
      write("caps", bytes, {
        DeviceType: deviceType, AdapterOrdinal: adapter, PresentationIntervals: 0x8000000f,
        PrimitiveMiscCaps: 0x70 | (caps.post_blend_srgb_convert ? 0x200000 : 0),
        // Native bit masks for implemented depth comparisons, filtering, addressing and blend factors.
        Caps2: 0x20000, DevCaps: 0x90000, ZCmpCaps: 0xff, AlphaCmpCaps: 0xff, StencilCaps: 0xff,
        SrcBlendCaps: eight ? 0x1fff : 0x3fff, DestBlendCaps: eight ? 0x07ff : 0x27ff,
        TextureCaps: 0x1e805 | (caps.alpha_palette ? 0x80 : 0),
        TextureFilterCaps: 0x03030300, CubeTextureFilterCaps: 0x03030300, VolumeTextureFilterCaps: 0x03030300,
        TextureAddressCaps: 0x17, VolumeTextureAddressCaps: 0x17,
        MaxTextureWidth: caps.max_extent, MaxTextureHeight: caps.max_extent, MaxVolumeExtent: Math.min(caps.max_extent, 2048),
        MaxTextureBlendStages: 8, MaxSimultaneousTextures: 8, MaxAnisotropy: 1,
        MaxStreamStride: 2048, MaxPrimitiveCount: 65535, MaxVertexIndex: 65535,
        [eight ? "MaxPixelShaderValue" : "PixelShader1xMaxValue"]: 1,
        MaxStreams: caps.max_streams, MaxPointSize: caps.max_point_size, MaxUserClipPlanes: caps.max_user_clip_planes,
        VertexShaderVersion: caps.vertex_shader_version, PixelShaderVersion: caps.pixel_shader_version,
        MaxVertexShaderConst: caps.max_vertex_constants,
        ...(eight ? {} : { NumSimultaneousRTs: caps.max_render_targets, NumberOfAdaptersInGroup: 1 }),
      });
    },
  };
}
