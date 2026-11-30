import { createSession } from "../index.js";

const words = values => new Uint8Array(new Uint32Array(values).buffer);
const counters = ["draws", "programPipelineBuilds", "programBindGroupBuilds", "bufferUploads", "bufferUploadBytes", "readbacks"];
const p95 = values => values.toSorted((a,b) => a-b)[Math.ceil(values.length * .95)-1];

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
    const report=[];
    async function run(name,draws,perFrame,action) {
      const prep=[],submit=[];
      const before=session.stats(), copied=copiedBytes, waits=lockWaits, start=performance.now();
      for(let i=0;i<draws;) {
        const first=performance.now();
        dev("begin_scene");
        const stop=Math.min(draws,i+perFrame);
        for(;i<stop;i++)action(i);
        dev("end_scene");
        const recorded=performance.now();
        session.flush();
        prep.push(recorded-first);
        submit.push(performance.now()-recorded);
        // Let WebGPU service validation and previous queue work between batches.
        if ((i/perFrame)%8===0) await new Promise(resolve=>setTimeout(resolve,0));
      }
      const submitted=performance.now();
      const after=session.stats();
      const image=await session.readbackDeviceSurface(device,target,0);
      if(after.draws-before.draws!==BigInt(draws))throw new Error(name+" lost draws");
      const measured=Object.fromEntries(counters.map(k=>[k,Number(after[k]-before[k])]));
      report.push({name,draws,drawsPerFrame:perFrame,prepareP95Ms:p95(prep),submitP95Ms:p95(submit),
        elapsedMs:performance.now()-start,readbackAndDrainMs:performance.now()-submitted,
        copiedBytes:copiedBytes-copied, lockWaits:lockWaits-waits,generatedVertices:0,...measured});
      return {measured,image};
    }
    const corpus=i=>{d8("set_vertex_shader",{value:shaders[i]});draw();};
    const cold=await run("4096 cold shader variants",4096,32,corpus);
    if(cold.measured.programPipelineBuilds!==4096)throw new Error("cold corpus reused a pipeline");
    const warm=await run("4096 warm shader variants",4096,32,corpus);
    if(warm.measured.programPipelineBuilds || warm.measured.bufferUploads)throw new Error("warm corpus rebuilt or uploaded");
    const offset=warm.image.pitch+4;
    if(warm.image.bytes[offset+2]!==255 || warm.image.bytes[offset+1]!==255)throw new Error("warm shader output");
    d8("set_vertex_shader",{value:2});dev("begin_scene");draw();dev("end_scene");session.flush();
    const alternate=await run("alternating FVF and shader",10000,100,i=>{
      d8("set_vertex_shader",{value:i%2 ? shaders[4095] : 2});draw();
    });
    if(alternate.measured.programPipelineBuilds || alternate.measured.bufferUploads)throw new Error("warm FVF/shader rebuilt or uploaded");
    await run("dynamic ring wrap and discard",400,4,i=>{
      const slot=i%4;
      write(slot*triangle.length,slot===0 ? 0x2000 : 0x1000);
      draw(slot*3);
    });
    return JSON.stringify({adapter:navigator.userAgent,parse4096ShadersMs:parseMs,report},null,2);
  } finally {session.free();}
}
