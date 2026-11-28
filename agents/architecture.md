# architecture

ringdx is designed to implement DirectX graphics apis on WebGPU. the planned distribution consists of one rust library and one javascript and typescript sdk published through npm. ring3, standalone tests, and demos use the same sdk.

```text
windows game executed by ring64
  -> ring3 resolves the guest call and supplies the graphics data
  -> ringdx sdk and rust library apply DirectX behavior
  -> WebGPU renders and presents the frame
```

## planned source layout

| path | responsibility |
| --- | --- |
| `src/directdraw/` | surface, palette, lock, blit, and flip behavior |
| `src/direct3d/` | version-specific devices, state, drawing, and command behavior from legacy Direct3D through D3D12 |
| `src/dxgi/` | adapter enumeration, swap chains, buffer resize, and `Present` behavior |
| `src/direct2d/` | shapes, images, effects, and glyph drawing |
| `src/directwrite/` | fonts, glyph selection, and text layout |
| `src/graphics/` | shared textures and buffers, their identity and lifetime, and data transfers |
| `src/shaders/` | Direct3D shader decoding and translation to wgsl |
| `src/webgpu/` | WebGPU resources, command encoding, submission, and canvas presentation through `wgpu` |
| `sdk/` | wasm loading, javascript and typescript entry points, and npm packaging |
| `tests/` | end-to-end api behavior and interoperability |
| `benchmarks/` | repeatable graphics workloads and performance measurements |

## boundaries and ownership

ring3 owns the windows call boundary. it resolves guest addresses using the calling process and supplies the relevant data. ringdx defines the byte range and layout a graphics operation requires and manages when that data is used. the sdk loads the wasm module, adapts values at its boundary, and delegates graphics behavior to rust. keep one authoritative definition for any shared transport layout and derive bindings or accessors from it.

each api owns its observable rules, including validation, result codes, and the lifetime of its api objects. api modules use shared graphics operations through explicit entry points. keep the shared graphics layer independent of api-specific state, the sdk, and ring3. place gpu handles and command encoding with the WebGPU implementation. a source boundary can be an ordinary function call. choose a copy, worker message, or separate package when its runtime or build requirement calls for one.

an api object can refer to the same backing resource as an object from another api. legacy Direct3D can draw into a DirectDraw surface. a D3D11 scene and a Direct2D overlay can write to the same back buffer, with DirectWrite supplying the text layout and DXGI presenting the result. the shared resource needs one identity and a lifetime that accounts for the api objects and submitted gpu work that still use it. the api that owns a rule such as `Lock` or `ResizeBuffers` applies it using that shared state.

## making architecture decisions

1. start with a real caller and its expected behavior. identify the graphics calls involved, the resources they share, and what the caller can observe in the result, ordering, or failure.
2. put the rule with the component that owns it. identify who creates, uses, replaces, and releases the relevant state. define what crosses each boundary, including how long borrowed bytes and resource references are valid.
3. choose the smallest source boundary that fits the responsibility. keep helpers with their callers. share code when it enforces the same rule or acts on the same resource. keep DirectX behavior, WebGPU implementation details, and the wasm transport layout distinct.
4. verify the result through the affected callers. when moving a boundary, move its relevant tests and update its consumers. a cached, batched, or direct path must preserve the order, errors, and lifetime guarantees of the operation it implements.

## tests and benchmarks

keep rust unit tests with the behavior they cover. use independent expected pixels and observable api results for interoperability tests. exercise a DirectDraw surface used by legacy Direct3D and a frame that combines Direct3D, Direct2D, DirectWrite, and DXGI. test the built npm package through its public entry point.

use workloads that isolate cpu draw preparation and texture transfer as well as workloads that exercise both together. record the build, environment, and workload when reporting a measurement. add local build output and tooling artifacts to `.gitignore` when they are introduced.
