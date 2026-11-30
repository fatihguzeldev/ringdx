# ringdx

ringdx renders DirectDraw and Direct3D calls through WebGPU. `createSession` accepts a canvas, an offscreen canvas, or no canvas for rendering to textures. each session owns its textures, buffers, and pending gpu work.

```js
import { createSession } from "ringdx";

const session = await createSession(document.querySelector("canvas"));
const call = (op, fields) => session.dispatchDirect3dDevice({ op, ...fields });
const factory = call("create_factory", { version: "d3d9" }).value;
const device = call("create_device", {
  factory,
  presentation: { width: 640, height: 480, format: "xrgb8888" },
}).value;

call("clear", { device, color: 0xff2060a0 });
await call("present", { device });
```

choose `d3d8`, `d3d9`, or `d3d9_ex` when creating the factory. version-specific calls use the corresponding `op` and a nested `request`. shader bytecode and upload data use `Uint8Array`. object handles and submission counters use `bigint`. errors expose the numeric Direct3D `hresult`. operations that need gpu completion or readback return a promise so the browser thread can keep running. call `session.free()` when the session is no longer needed.

use `dispatchDirectDraw` and `dispatchDirect3d` for the legacy DirectDraw and Direct3D interfaces. the programmable device api covers a subset of Direct3D 8, 9, and 9Ex. query `caps` and `check_format` for advertised support. `stats()` reports resource uploads, shader pipeline and bind group builds, render passes, and explicit pixel readbacks.
