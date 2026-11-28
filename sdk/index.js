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
