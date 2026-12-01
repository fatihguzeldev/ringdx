# architecture

ringdx is designed to implement DirectX graphics APIs in one Rust library targeting WebGPU. a game can keep a DirectDraw surface bound to a Direct3D device across flips, or draw a D3D11 scene and a Direct2D text overlay into the same DXGI back buffer. both frames establish what must be shared.

## follow a frame

1. an API receives a call, checks it against its current objects and applies the version's observable rules. a setter can update a binding and return immediately. a draw resolves the bound surface and its subresources at the point the API prescribes.
2. shared graphics code tracks the regions and storage versions an operation needs. an immediate draw can use the current pass, bindings and retained storage directly. create an intermediate command record when replay, deferred execution or an ordering dependency requires it. accepted work keeps its storage versions alive. a later flip, discard or resize can replace storage while earlier work still uses its original pixels.
3. the WebGPU backend encodes ready operations, orders transfers against draws, and submits batches when their results must become visible. the API that accepted a present controls the buffer rotation and status. the backend transfers the accepted image to the canvas or completes an offscreen frame.
4. a read that depends on unfinished GPU work waits for the relevant writer. the host can resume the caller when the result is ready. font discovery, text layout and other CPU-only calls return directly when their inputs are available.

## owners

| responsibility | owner |
| --- | --- |
| API objects and bindings | DirectDraw, Direct3D, DXGI, Direct2D and DirectWrite each define object identity, reference behavior, valid state, errors and their observation points. revisions of a family share rules where those rules agree. Direct3D Retained Mode owns its scene objects. |
| shared storage | graphics code owns allocations, overlapping ranges, subresource versions, CPU mappings and retirement of storage retained by recorded and submitted work. an API view carries its own interpretation and access rights. |
| GPU execution | the WebGPU backend owns device and queue handles, texture and buffer realizations, encoders and completion notifications. an API with explicit queues or fences owns their DirectX ordering and values. |
| shaders and utilities | shader frontends decode their respective bytecode and lower supported operations for execution. source compilers produce the native bytecode or diagnostics their Windows interfaces promise. utilities create and return objects through the owning API. |
| host services | the caller supplies the relevant memory, process and thread identity, callbacks, windows and events. ring3 resolves guest addresses and Windows calling conventions. ringdx defines the bytes, access rights and lifetime a graphics operation needs. core fixtures can supply these services directly. |

## identity and ordering

binding a DirectDraw back buffer retains the logical surface. a draw retains its current storage. after a flip the next draw resolves the same binding to the next storage version. with D3D11 and Direct2D, two valid views can write the same storage while their API objects, resource domains and reference counts stay distinct. DXGI decides whether a live view prevents resize. already-submitted GPU work can finish on retired storage.

capturing upload bytes at API return fixes what the caller supplied. visibility to draws follows command order. if a draw still needs the old texture contents, an update must preserve them until that draw reads them. direct queue writes, batching and cached views must reproduce that sequence.

the host can deliver nested callbacks or messages while a guest call is pending. preserve the calling process, logical thread and device generation across that interval. the API specifies which effects survive failure and where the caller observes them. capability queries use the features and limits of the created device and the DirectX behavior each execution path can deliver.

## verification

start with DirectDraw and immediate-mode Direct3D. bind a back buffer once, draw two distinct colors across successive flips, and check both front and back contents at each step. follow with a D3D11 scene, a DirectWrite layout painted by Direct2D into the same back buffer, and a DXGI present and resize. hold a view through the first resize attempt, then release all conflicting bindings and views and retry.

use independently specified results or a matching Windows implementation for pixels, status, identity and event ordering. record CPU preparation, upload bytes, queue submission, GPU completion and frame latency separately. put code with the owner exercised by these calls. introduce a source or runtime boundary when a concrete consumer, lifetime or build requirement needs one.
