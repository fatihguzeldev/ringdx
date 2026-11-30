import { createSession } from "../index.js";

function distribution(samples) {
  const sorted = [...samples].sort((a, b) => a - b);
  const at = fraction => sorted[Math.ceil(sorted.length * fraction) - 1];
  return { median: at(.5), p95: at(.95), p99: at(.99), samples };
}
const bytes = typed => new Uint8Array(typed.buffer, typed.byteOffset, typed.byteLength);
const counters = ["uploads", "uploadBytes", "bufferUploads", "bufferUploadBytes", "draws",
  "programPipelineBuilds", "programBindGroupBuilds", "programRenderPasses", "readbacks", "resolveBytes", "readbackBytes"];

export async function benchmarkD3d9() {
  const adapter = await navigator.gpu.requestAdapter();
  const sessions = [];
  for (let index = 0; index < 3; index++) sessions.push(await runSession());
  const info = adapter?.info;
  return JSON.stringify({ browser: navigator.userAgent, platform: navigator.platform,
    adapter: info && { vendor: info.vendor, architecture: info.architecture, device: info.device,
      description: info.description }, timestampQuery: adapter?.features.has("timestamp-query"), sessions });
}

async function runSession() {
  const session = await createSession();
  try {
    const call = (op, args) => session.dispatchDirect3dDevice({op,...args});
    const factory = call("create_factory", {version:"d3d9"}).value;
    const device = call("create_device", {factory, presentation:{width:32,height:32,format:"xrgb8888"}}).value;
    const dev = (op, args) => call(op, {device,...args});
    const d9 = (op, args) => call("d3d9", {request:{op,device,...args}}).value;
    const upload = (buffer,data,flags=0) => {
      const lease = dev("lock_buffer", {buffer,flags}).value;
      dev("unlock_buffer", {buffer,token:lease.token,bytes:data});
    };
    const buffer = (buffer_type,data,pool="default",usage=0) => {
      const id = dev("create_buffer", {buffer_type,size:data.length,pool,usage}).value;
      upload(id,data);
      return id;
    };
    const bind = (slot,buffer,stride) => dev("set_stream_source",{slot,source:{buffer,stride,offset:0}});
    const triangle = () => dev("draw_indexed",{primitive:"triangle_list",base_vertex:0,
      min_vertex:0,vertex_count:3,start_index:0,primitive_count:1});
    const positions = bytes(new Float32Array([-.4,.4,.2, -.4,-.4,.2, .4,.4,.2]));
    const xyz = buffer("vertex",positions);
    bind(0,xyz,12);
    const indices = buffer("index16",bytes(new Uint16Array([0,1,2])));
    dev("set_indices",{buffer:indices});
    dev("set_render_state",{state:22,value:1});
    dev("set_fvf",{fvf:2});
    const results = [];
    const query = kind => d9("create_query", { kind }).value;
    const issue = (query, flags = 1) => d9("issue_query", { query, flags });
    const get = async (query, size) => {
      const deadline = performance.now() + 10_000;
      while (performance.now() < deadline) {
        const result = d9("get_query_data", { query, size, flags: 1 }).value;
        if (result.hresult === 0) return result.data;
        await new Promise(resolve => setTimeout(resolve, 0));
      }
      throw new Error("D3D9 benchmark query did not complete");
    };
    const fence = query("event");
    const timer = d9("check_query_support", { kind: "timestamp" }).value && {
      start: query("timestamp"), end: query("timestamp"), frequency: query("timestamp_freq"),
      disjoint: query("timestamp_disjoint"),
    };
    const startGpu = () => {
      if (timer) { issue(timer.disjoint, 2); issue(timer.start); }
    };
    const endGpu = () => {
      if (timer) { issue(timer.end); issue(timer.disjoint); issue(timer.frequency); }
      issue(fence);
    };
    const gpuMs = async () => {
      if (!timer) return null;
      const [start, end, hz, disjoint] = await Promise.all([
        get(timer.start, 8), get(timer.end, 8), get(timer.frequency, 8), get(timer.disjoint, 4),
      ]);
      return disjoint || !hz ? null : Number(end - start) * 1000 / Number(hz);
    };
    async function measure(name, total, perFrame, action) {
      const before = session.stats(), prepare = [], submit = [], frames = [];
      const started = performance.now();
      startGpu();
      for (let i = 0; i < total;) {
        const frame = performance.now();
        dev("begin_scene");
        const end = Math.min(i + perFrame, total);
        for (; i < end; i++) action(i);
        dev("end_scene");
        const prepared = performance.now();
        session.flush();
        const submitted = performance.now();
        prepare.push(prepared - frame);
        submit.push(submitted - prepared);
        frames.push(submitted - frame);
      }
      endGpu();
      const queued = performance.now();
      await get(fence, 4);
      const finished = performance.now();
      const after = session.stats();
      if (after.draws - before.draws !== BigInt(total)) throw new Error(name + " dropped draws");
      results.push({ name, total, perFrame, preparationMs: distribution(prepare),
        submissionMs: distribution(submit), cpuFrameMs: distribution(frames),
        queueDrainMs: finished - queued, elapsedMs: finished - started, gpuTimelineMs: await gpuMs(),
        liveResourceBytes: Number(after.liveResourceBytes),
        ...Object.fromEntries(counters.map(key => [key, Number(after[key] - before[key])])),
      });
    }
    // Both shaders return the same color. Different bytecode exercises pipeline selection.
    const prefix = [0xffff0200,0x05000051,0xa00f0000,0x3f800000,0x3e800000,0,0x3f800000];
    const begin=performance.now();
    const shaders=[
      [...prefix,0x02000001,0x800f0800,0xa0e40000,0xffff],
      [...prefix,0x02000001,0x800f0000,0xa0e40000,0x02000001,0x800f0800,0x80e40000,0xffff],
    ].map(words=>dev("create_shader",{bytes:bytes(new Uint32Array(words))}).value);
    const parseMs=performance.now()-begin;
    dev("set_shader",{vertex:false,shader:shaders[0]});
    await measure("first shader draw",1,1,triangle);
    await measure("single material",10000,100,triangle);
    await measure("alternating pipelines",4096,64,i=>{
      dev("set_shader",{vertex:false,shader:shaders[i%2]});triangle();
    });
    dev("set_shader",{vertex:false,shader:null});
    const decl=new Uint8Array([0,0,0,0,2,0,0,0, 1,0,0,0,4,0,10,0, 255,0,0,0,17,0,0,0]);
    const declaration=dev("create_declaration",{bytes:decl}).value;
    dev("set_declaration",{declaration});
    const colors=buffer("vertex",new Uint8Array(4*4).fill(255));
    bind(1,colors,4);
    d9("set_stream_source_freq",{stream:0,setting:0x40000004});
    d9("set_stream_source_freq",{stream:1,setting:0x80000001});
    await measure("four instances",1000,50,triangle);
    d9("set_stream_source_freq",{stream:0,setting:1});
    d9("set_stream_source_freq",{stream:1,setting:1});
    dev("set_fvf",{fvf:2});
    for(const [pool,usage,flags] of [["default",512,8192],["managed",0,0]]) {
      const stream=buffer("vertex",positions,pool,usage);
      bind(0,stream,12);
      await measure(pool+" buffer updates",100,1,i=>{
        positions[0]=i&3;upload(stream,positions,flags);triangle();
      });
    }
    const image=dev("create_image",{spec:{desc:{width:1920,height:1080,format:"argb8888"},pool:"default",usage:1,surface:true}}).value;
    dev("set_render_target",{target:image});
    bind(0,xyz,12);
    dev("set_shader",{vertex:false,shader:shaders[0]});
    await measure("1080p render-to-texture",100,1,triangle);
    // Keep frame latency separate from throughput. Each frame waits for its own fence,
    // with both GPU timestamps in the submission containing that frame's draw.
    const latency = [], gpu = [], prep = [], submit = [];
    let peakLiveBytes = 0;
    for (let frame = 0; frame < 720; frame++) {
      const start = performance.now();
      startGpu();
      dev("begin_scene"); triangle(); dev("end_scene");
      endGpu();
      const prepared = performance.now();
      session.flush();
      const submitted = performance.now();
      await get(fence, 4);
      const finished = performance.now();
      const duration = await gpuMs();
      if (frame >= 120) {
        latency.push(finished - start);
        prep.push(prepared - start);
        submit.push(submitted - prepared);
        if (duration !== null) gpu.push(duration);
        peakLiveBytes = Math.max(peakLiveBytes, Number(session.stats().liveResourceBytes));
      }
    }
    const steady1080p = { warmup: 120, frames: 600, completionMs: distribution(latency),
      preparationMs: distribution(prep), submissionMs: distribution(submit),
      gpuMs: gpu.length ? distribution(gpu) : null, peakLiveBytes };
    const readTime=performance.now();
    const pixels=await session.readbackDeviceSurface(device,image,0);
    const readbackMs=performance.now()-readTime;
    const offset=500*pixels.pitch+800*4;
    if(pixels.bytes[offset+2]!==255 || Math.abs(pixels.bytes[offset+1]-64)>1)throw new Error("1080p target pixel mismatch");
    return { shaderParseMs: parseMs, readbackMs, readbackBytes: pixels.bytes.byteLength, results, steady1080p };
  } finally {session.free();}
}
