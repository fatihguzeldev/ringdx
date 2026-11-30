import { createSession } from "../index.js";

const words = values => new Uint8Array(new Uint32Array(values).buffer);
const counters = ["draws", "programPipelineBuilds", "programBindGroupBuilds", "bufferUploads", "bufferUploadBytes", "readbacks"];
const percentiles = values => {
  const sorted = values.toSorted((a,b)=>a-b);
  return Object.fromEntries([50,95,99].map(p=>["p"+p, sorted[Math.ceil(sorted.length*p/100)-1]]));
};

export async function benchmarkD3d8() {
  const session = await createSession();
  try {
    const call = (op, args) => session.dispatchDirect3dDevice({op, ...args}).value;
    const factory = call("create_factory", {version:"d3d8"});
    const device = call("create_device", {factory, presentation:{width:4,height:4,format:"xrgb8888"}});
    const dev = (op, args) => call(op, {device, ...args});
    const d8 = (op, args) => call("d3d8", {request:{op,device,...args}});
    const target=dev("back_buffer");
    const triangle = new Uint8Array(new Float32Array([-.9,.9,.2, -.9,-.9,.2, .9,.9,.2]).buffer);
    const buffer = dev("create_buffer",{buffer_type:"vertex",size:triangle.length*4,pool:"default",usage:512});
    let copiedBytes=0, lockWaits=0;
    function write(offset,flags) {
      const lease=dev("lock_buffer",{buffer,offset,size:triangle.length,flags});
      if (lease instanceof Promise) {lockWaits++;throw new Error("dynamic vertex lock waited for an in-flight slice");}
      dev("unlock_buffer",{buffer,token:lease.token,bytes:triangle});
      copiedBytes+=triangle.length;
    }
    write(0,0x2000);
    dev("set_stream_source",{slot:0,source:{buffer,offset:0,stride:12}});
    dev("set_render_state",{state:22,value:1});
    const declaration=words([0x20000000,0x40020000,0xffffffff]);
    // Each literal is a distinct executable program and results in distinct WGSL.
    const parseStart=performance.now();
    const shaders=Array.from({length:4096},(_,i) => {
      const red=(i%256)/255, green=Math.floor(i/256)/15;
      const color=new Uint32Array(new Float32Array([red,green,.5,1]).buffer);
      return d8("create_vertex_shader",{declaration,function:words([
        0xfffe0101,81,0xa00f0000,...color, 1,0xc00f0000,0x90e40000,
        1,0xd00f0000,0xa0e40000,0xffff])});
    });
    const parseMs=performance.now()-parseStart;
    const draw=(start_vertex=0)=>dev("draw",{primitive:"triangle_list",primitive_count:1,start_vertex});
    const companion=call("create_device",{factory:call("create_factory",{version:"d3d9"}),presentation:{width:4,height:4,format:"xrgb8888"}});
    const timer=(op,args)=>call("d3d9",{request:{op,device:companion,...args}}).value;
    const query=kind=>timer("create_query",{kind});
    const issue=(query,flags=1)=>timer("issue_query",{query,flags});
    const poll=async (query,size)=>{
      const start=performance.now();
      while (performance.now()-start<180000) {
        const response=timer("get_query_data",{query,size,flags:1});
        if(response.hresult===0)return response.data;
        await new Promise(resolve=>setTimeout(resolve,0));
      }
      throw new Error("D3D8 benchmark GPU completion timeout");
    };
    const timestamps=timer("check_query_support",{kind:"timestamp"});
    const first=timestamps && query("timestamp"), last=timestamps && query("timestamp");
    const frequency=timestamps && query("timestamp_freq"),disjoint=timestamps && query("timestamp_disjoint");
    const event=query("event");
    if(timestamps)issue(frequency);
    const hz=timestamps ? Number(await poll(frequency,8)):0;
    const report=[];
    async function run(name,draws,perFrame,action) {
      const samples=[];
      const before=session.stats(), copied=copiedBytes, waits=lockWaits, start=performance.now();
      let previous=start;
      for(let i=0;i<draws;) {
        const previousStats=session.stats();
        const interval=performance.now()-previous;
        previous=performance.now();
        if(timestamps){issue(disjoint,2);issue(first);}
        const prepareStart=performance.now();
        dev("begin_scene");
        const stop=Math.min(draws,i+perFrame);
        for(;i<stop;i++)action(i);
        dev("end_scene");
        const recorded=performance.now();
        if(timestamps){issue(last);issue(disjoint);}
        issue(event);
        const submitStart=performance.now();
        session.flush();
        const submitted=performance.now();
        await poll(event,4);
        const completed=performance.now();
        let gpuMs=null;
        if(timestamps){
          const ticks=(await poll(last,8))-(await poll(first,8));
          if((await poll(disjoint,4))===0)gpuMs=Number(ticks)*1000/hz;
        }
        const after=session.stats();
        samples.push({prepareMs:recorded-prepareStart,submitMs:submitted-submitStart,
          completionMs:completed-submitted, frameMs:completed-previous, intervalMs:interval,
          gpuMs, uploadBytes:Number(after.bufferUploadBytes-previousStats.bufferUploadBytes),
          textureUploadBytes:Number(after.uploadBytes-previousStats.uploadBytes),
          readbackBytes:Number(after.readbackBytes-previousStats.readbackBytes),resolveBytes:Number(after.resolveBytes-previousStats.resolveBytes),
          liveResourceBytes:Number(after.liveResourceBytes)});
      }
      const after=session.stats();
      const beforeReadback=performance.now();
      const image=await session.readbackDeviceSurface(device,target,0);
      if(after.draws-before.draws!==BigInt(draws))throw new Error(name+" lost draws");
      const measured=Object.fromEntries(counters.map(k=>[k,Number(after[k]-before[k])]));
      const summary=Object.fromEntries(["prepareMs","submitMs","completionMs","frameMs","intervalMs","gpuMs"]
        .map(key=>[key,percentiles(samples.map(s=>s[key]).filter(v=>v!==null))]));
      report.push({name,draws,drawsPerFrame:perFrame,frames:samples.length,summary,
        peakSampledLiveResourceBytes:Math.max(...samples.map(s=>s.liveResourceBytes)),
        elapsedMs:performance.now()-start,verificationReadbackMs:performance.now()-beforeReadback,
        verificationReadbackBytes:image.bytes.length,copiedBytes:copiedBytes-copied,
        lockWaits:lockWaits-waits,generatedVertices:0,...measured,samples});
      return {measured,image};
    }
    const corpus=i=>{d8("set_vertex_shader",{value:shaders[i]});draw();};
    const cold=await run("4096 cold shader variants",4096,32,corpus);
    if(cold.measured.programPipelineBuilds!==4096)throw new Error("cold corpus reused a pipeline");
    const warm=await run("4096 warm shader variants",4096,32,corpus);
    if(warm.measured.programPipelineBuilds || warm.measured.bufferUploads)throw new Error("warm corpus rebuilt or uploaded");
    const offset=warm.image.pitch+4;
    if(warm.image.bytes[offset+2]!==255 || warm.image.bytes[offset+1]!==255 || Math.abs(warm.image.bytes[offset]-128)>1)throw new Error("warm shader output");
    d8("set_vertex_shader",{value:2});dev("begin_scene");draw();dev("end_scene");session.flush();
    const alternate=i=>{d8("set_vertex_shader",{value:i%2 ? shaders[4095] : 2});draw();};
    const dynamic=i=>{
      const slot=i%4;
      write(slot*triangle.length,slot===0 ? 0x2000 : 0x1000);
      draw(slot*3);
    };
    await run("alternating FVF and shader warmup",12000,100,alternate);
    for(const [name,count] of [["alternating FVF and shader",10000],["alternating 600-frame steady state",60000]]) {
      const {measured}=await run(name,count,100,alternate);
      if(measured.programPipelineBuilds || measured.bufferUploads)throw new Error("warm FVF/shader rebuilt or uploaded");
    }
    await run("dynamic ring warmup",480,4,dynamic);
    await run("100-frame dynamic ring wrap and discard",400,4,dynamic);
    await run("600-frame dynamic ring steady state",2400,4,dynamic);
    const adapter=await navigator.gpu.requestAdapter({powerPreference:"high-performance"});
    const info=adapter.info??{};
    const limitKeys=["maxTextureDimension2D","maxBufferSize","maxVertexBuffers","maxSampledTexturesPerShaderStage","maxColorAttachments","maxColorAttachmentBytesPerSample","maxInterStageShaderVariables"];
    return JSON.stringify({browser:navigator.userAgent,adapter:{vendor:info.vendor,architecture:info.architecture,
      device:info.device,description:info.description,isFallbackAdapter:info.isFallbackAdapter,
      features:[...adapter.features].sort(),limits:Object.fromEntries(limitKeys.map(k=>[k,adapter.limits[k]]))},
      resolution:[4,4],pacing:"explicit queue completion per batch",timestampFrequencyHz:hz,parse4096ShadersMs:parseMs,
      correctness:{coldPipelines:4096,warmPipelines:0,fixtureRgb:[255,255,128]},report});
  } finally {session.free();}
}
