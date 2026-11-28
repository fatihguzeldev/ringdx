import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { test } from "node:test";

import { createSession } from "../index.js";

test("the sdk loads without browser globals and packages a wasm module", async () => {
  assert.equal(typeof createSession, "function");
  const wasm = await readFile(new URL("../pkg/ringdx_bg.wasm", import.meta.url));
  assert.equal(WebAssembly.validate(wasm), true);
});
