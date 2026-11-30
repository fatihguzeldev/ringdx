# Direct3D 8, 9 and 9Ex verification

The package exercises the Rust renderer on WebGPU. Windows C fixtures call the installed Microsoft runtime independently. Building those executables verifies the headers and link settings. A successful Windows run is required for a native comparison.

| Spec | Paths exercised | Remaining verification |
| --- | --- | --- |
| Direct3D 8 | SDK 120 and 220, FVF and programmable declarations, shader tokens, two-phase and dependent texture reads, ProcessVertices, patch capture/replay, index base, state blocks, locks, copies and reset. Three Chrome sessions exercised 4,096 distinct shader pipelines, 10,000 alternating draws and dynamic buffer wraparound. | Run the native 8.0 and 8.1 reference cases. Check the final shader and raster state changes on the combined revision. |
| Direct3D 9 | Creation flags and stream divisors, managed and dynamic buffers, cube and volume textures, shader constants and modern shader instructions, state blocks, independent target writes, clip planes, sRGB, 4× MSAA, depth/stencil transfer, actual GPU timestamps, device loss and reset. | Verify the volume texture fixture on Safari, repeat GPU timing on the combined build and run the Windows reference. Shader caps currently report the qualified legacy floor. |
| Direct3D 9Ex | Base/Ex object identities, display changes, queued flips, nonblocking presentation, forced immediate presentation, allocation residency and sharing, A1 composition, gamma, independent depth/stencil transfer and destructive reset. | Finish the three-session flip/copy measurement matrix and run the native presentation and shared-resource reference on an interactive Windows desktop. |

The source of the expected pixels and native status checks is in `sdk/test/`, `tests/` and `tests/windows/`. The Windows entry point is `tests/windows/run-references.ps1`. Browser performance results describe the measured host and workload. They do not establish equivalence to native Windows or a speed advantage over another implementation.
