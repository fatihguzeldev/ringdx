import initialize, { BrowserSession } from "./pkg/ringdx.js";

let initialization;

export async function createSession(canvas, options) {
  initialization ??= initialize(options?.wasm === undefined
    ? undefined
    : { module_or_path: options.wasm }).catch((error) => {
    initialization = undefined;
    throw error;
  });
  await initialization;
  return BrowserSession.create(canvas);
}

export function Direct3DCreate8(session, sdkVersion = 220) {
  try {
    return session.dispatchDirect3dDevice({ op: "direct3d_create8", sdk_version: sdkVersion }).value;
  } catch (error) {
    if (error.hresult === 0x8876086c) return null;
    throw error;
  }
}

export function Direct3DCreate9(session, sdkVersion = 32) {
  return session.dispatchDirect3dDevice({ op: "direct3d_create9", sdk_version: sdkVersion }).value ?? null;
}

export function Direct3DCreate9Ex(session, sdkVersion = 32) {
  return session.dispatchDirect3dDevice({ op: "direct3d_create9_ex", sdk_version: sdkVersion }).value;
}
