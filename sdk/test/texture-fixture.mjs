// Sample every Direct3D cube face and each depth slice using an ordinary ps_2_0 draw.
export async function verifySampledTextures({session, device, dev, draw, words, check, pixel}) {
  const texture = (op, fields) => dev("texture", {request: {op, ...fields}}).value;
  const back = dev("back_buffer").value;
  const spec = {desc: {width: 2, height: 2, format: "argb8888"}, levels: 1, pool: "managed"};
  const cube = texture("create_cube", {spec});
  const volume = texture("create_volume", {spec, depth: 2});
  const colors = [
    [0, 0, 255, 255], [0, 255, 0, 255], [255, 0, 0, 255],
    [0, 255, 255, 255], [255, 0, 255, 255], [255, 255, 0, 255],
  ];
  const write = (bytes, start, count, color) => {
    for (let i = start; i < start + count; i += 4) bytes.set(color, i);
  };
  for (let face = 0; face < 6; face++) {
    const image = texture("cube_surface", {texture: cube, face, level: 0});
    const lease = (await dev("lock_image", {image})).value;
    write(lease.pixels.bytes, 0, 16, colors[face]);
    dev("unlock_image", {image, token: lease.token, pixels: lease.pixels});
  }
  const box = (await dev("texture", {request: {op: "lock_box", texture: volume}})).value;
  write(box.bytes, 0, 16, colors[3]);
  write(box.bytes, 16, 16, colors[4]);
  texture("unlock_box", {texture: volume, token: box.token, bytes: box.bytes});

  const render = async (texture, declaration, coordinates, expected) => {
    const bytes = words([
      0xffff0200, 0x0200001f, declaration, 0xa00f0800, // dcl_cube/dcl_volume s0
      0x02000001, 0x800f0001, 0xa0e40000,             // mov r1, c0
      0x03000042, 0x800f0000, 0x80e40001, 0xa0e40800,// texld r0, r1, s0
      0x02000001, 0x800f0800, 0x80e40000, 0xffff,
    ]);
    const shader = dev("create_shader", {bytes}).value;
    dev("set_shader", {shader, vertex: false});
    dev("set_texture", {slot: 0, texture});
    for (let i = 0; i < coordinates.length; i++) {
      dev("set_constants", {vertex: false, start: 0, values: {bank: "float", values: [[...coordinates[i], 1]]}});
      draw(dev);
      const result = await session.readbackDeviceSurface(device, back, 0);
      check(pixel(result, 8, 8).join() === expected[i].slice(0,3).join(), `sample ${coordinates[i]} produced ${pixel(result,8,8)}`);
    }
  };
  await render(cube, 0x98000000, [[1,0,0],[-1,0,0],[0,1,0],[0,-1,0],[0,0,1],[0,0,-1]], colors);
  await render(volume, 0xa0000000, [[.5,.5,.25],[.5,.5,.75]], [colors[3], colors[4]]);
}

export async function verifyMultisampling({session, device, dev, d3d9, draw, check, pixel, countSamples}) {
  const back = dev("back_buffer").value;
  dev("clear", {color: 0xff0000ff, depth: 1, stencil: 0});
  dev("clear", {color: 0xffffff00, depth: .5, stencil: 3, rects: [{left: 26, top: 26, right: 30, bottom: 30}]});
  const passed = await countSamples(d3d9, () => draw(dev));
  const resolved = await session.readbackDeviceSurface(device, back, 0);
  let total = 0;
  let mixed = 0;
  for (let y = 0; y < 32; y++) {
    for (let x = 0; x < 32; x++) {
      const [blue, green, red] = pixel(resolved, x, y);
      if (red > 0) continue; // yellow clear did not issue a draw
      const coverage = Math.round(green * 4 / 255);
      total += coverage;
      if (coverage > 0 && coverage < 4) {
        mixed++;
        check(Math.abs(blue + green - 255) <= 1, "MSAA edge lost background samples");
      }
    }
  }
  check(passed === total && mixed > 0, `4x occlusion ${passed} differs from ${total} covered samples (${mixed} edge pixels)`);
  check(pixel(resolved, 28, 28).join() === "0,255,255", "4x partial clear missed covered pixels");
  const target = dev("create_image", {spec: {desc:{width:32,height:32,format:"xrgb8888"},pool:"default",usage:1,surface:true}}).value;
  d3d9("stretch_rect", {source:back,target,filter:0});
  const copied = await session.readbackDeviceSurface(device,target,0);
  check(copied.bytes.every((v,i) => v === resolved.bytes[i]), "explicit multisample resolve changed pixels");
  const depth = dev("get_depth_stencil").value;
  const copyDepth = d3d9("create_depth_stencil_surface", {spec:{desc:{width:32,height:32,format:"depth24_stencil8"},pool:"default",usage:2,surface:true,sample_count:4}}).value;
  dev("clear", {depth:0.125,stencil:7});
  d3d9("stretch_rect",{source:depth,target:copyDepth});
  dev("clear", {depth:1,stencil:0});
  dev("set_depth_stencil",{surface:copyDepth});
  check(await countSamples(d3d9,()=>draw(dev))===0,"StretchRect lost multisample depth");
  dev("set_render_state",{state:23,value:8}); // ALWAYS depth
  dev("set_render_state",{state:52,value:1});
  dev("set_render_state",{state:56,value:3}); // EQUAL stencil
  dev("set_render_state",{state:57,value:7});
  check(await countSamples(d3d9,()=>draw(dev))===passed,"StretchRect lost packed stencil");
  await dev("present");
}

// Each texel identifies its integer (u,v), so failed camera transforms identify
// which component or matrix row reached the sampler.
export async function verifyGeneratedCoordinates({session,device,dev,pixel,check,version,textureShader}) {
  const back=dev("back_buffer").value;
  const texture=dev("create_image",{spec:{desc:{width:4,height:4,format:"argb8888"},levels:1,pool:"managed"}}).value;
  const lease=(await dev("lock_image",{image:texture})).value;
  for(let v=0;v<4;v++) for(let u=0;u<4;u++) lease.pixels.bytes.set([u*50,v*50,255,255],v*lease.pixels.pitch+4*u);
  dev("unlock_image",{image:texture,token:lease.token,pixels:lease.pixels});
  dev("set_texture",{slot:0,texture});
  const stage=(state,value)=>dev("set_texture_stage_state",{stage:0,state,value});
  stage(1,2);stage(2,2); // SELECTARG1 TEXTURE
  dev("set_render_state",{state:22,value:1});
  dev("set_render_state",{state:137,value:0}); // lighting
  const positions=[[-.8,.8,.25],[-.8,-.8,.25],[.8,.8,.25]];
  const render=async (normal,uv,expected,label)=>{
    const formats=[0,3,0,1,2];
    dev("set_fvf",{fvf:0x12|(uv.length?0x100|(formats[uv.length]<<16):0)});
    const verts=new Float32Array(positions.flatMap(p=>[...p,...normal,...uv]));
    dev("clear",{color:0xff000000});
    dev("begin_scene");
    dev("draw_up",{primitive:"triangle_list",primitive_count:1,stride:4*(6+uv.length),bytes:new Uint8Array(verts.buffer)});
    dev("end_scene");
    const image=await session.readbackDeviceSurface(device,back,0);
    const actual=pixel(image,8,8);
    check(actual.join()===[expected[0]*50,expected[1]*50,255].join(),version+" "+label+" sampled "+actual);
  };
  const identity=[[1,0,0,0],[0,1,0,0],[0,0,1,0],[0,0,0,1]];
  dev("set_transform",{state:2,matrix:[[1,0,0,0],[0,1,0,0],[0,0,1,0],[1.15,.15,0,1]]});
  dev("set_transform",{state:3,matrix:[[1,0,0,0],[0,1,0,0],[0,0,1,0],[-1.15,-.15,0,1]]});
  stage(11,0x20000);
  await render([0,0,1],[],[2,2],"camera-space position");
  dev("set_transform",{state:2,matrix:[[2,0,0,0],[0,1,0,0],[0,0,1,0],[0,0,0,1]]});
  dev("set_transform",{state:3,matrix:[[.5,0,0,0],[0,1,0,0],[0,0,1,0],[0,0,0,1]]});
  stage(11,0x10000);
  await render([.75,.875,0],[],[1,3],"camera-space inverse normal");
  dev("set_transform",{state:2,matrix:identity});
  dev("set_transform",{state:3,matrix:identity});
  dev("set_render_state",{state:142,value:0}); // infinite viewer
  stage(11,0x30000);
  await render([.6,0,.8],[],[3,0],"reflection vector");
  if(version==="d3d9") {
    stage(11,0x40000);
    await render([.6,0,.8],[],[3,2],"sphere map");
    const ps=dev("create_shader",{bytes:textureShader}).value;
    dev("set_shader",{vertex:false,shader:ps});
    await render([.6,0,.8],[],[3,2],"generated coordinates passed to ps_2_0");
    dev("set_shader",{vertex:false,shader:null});
  }
  stage(11,0);stage(24,0x103);
  for(let n=1;n<=3;n++) {
    const matrix=Array.from({length:4},()=>[0,0,0,0]);
    matrix[n]=[1.5,.75,2,0];
    dev("set_transform",{state:16,matrix});
    await render([0,0,1],Array(n).fill(.125),[3,1],"projected "+n+"-component input");
  }
}
