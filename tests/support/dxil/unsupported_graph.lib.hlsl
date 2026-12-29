// dxc -T lib_6_8 -Qstrip_debug -Qstrip_reflect -Fo unsupported_graph.lib.dxil unsupported_graph.lib.hlsl
RWByteAddressBuffer result : register(u0);
[Shader("node")]
[NodeLaunch("broadcasting")]
[NodeIsProgramEntry]
[NodeDispatchGrid(1, 1, 1)]
[NumThreads(1, 1, 1)]
void WriteNode() { result.Store(0, 42); }
