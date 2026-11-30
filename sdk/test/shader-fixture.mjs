function expectPixel(image, x, y, rgb) {
  const start = y * image.pitch + 4 * x;
  const actual = [image.bytes[start + 2], image.bytes[start + 1], image.bytes[start]];
  if (actual.some((value, i) => Math.abs(value - rgb[i]) > 1)) {
    throw new Error(`shader pixel (${x}, ${y}) expected ${rgb}, got ${actual}`);
  }
}

export async function verifyLegacyShaderPixels(session, {call, device, dev}, words) {
  const d8 = (op, args = {}) => call("d3d8", {request: {op, device, ...args}}).value;
  const target = dev("back_buffer").value;
  const vertex = d8("create_vertex_shader", {
    declaration: words([0x20000000,0x40020000,0x40000004,0x40040005,0xffffffff]),
    function: words([
      0xfffe0101,
      1,0xc00f0000,0x90e40000, // oPos = v0
      1,0xc0010002,0x90000004, // oPts = v4.x
      1,0xd00f0000,0x90e40005, // oD0 = v5
      0xffff
    ])
  });
  const pixel = d8("create_pixel_shader", {function: words([0xffff0101,1,0x800f0000,0x90e40000,0xffff])});
  d8("set_vertex_shader", {value:vertex});
  d8("set_pixel_shader", {value:pixel});
  dev("set_render_state", {state:154,value:0x3f800000});
  const point = new Uint8Array(20);
  const data = new DataView(point.buffer);
  data.setFloat32(8,0.25,true);
  data.setFloat32(12,8,true);
  data.setUint32(16,0xff00ff00,true);
  const drawPoint = async () => {
    dev("clear", {color:0xff000000});
    dev("begin_scene");
    dev("draw_up", {primitive:"point_list",primitive_count:1,stride:20,bytes:point});
    dev("end_scene");
    return session.readbackDeviceSurface(device,target,0);
  };
  let image = await drawPoint();
  expectPixel(image,13,13,[0,255,0]);
  expectPixel(image,19,19,[0,255,0]);
  expectPixel(image,10,16,[0,0,0]);
  d8("delete_vertex_shader", {value:vertex});
  d8("delete_pixel_shader", {value:pixel});
  if (d8("get_vertex_shader") !== 0 || d8("get_pixel_shader") !== 0) throw new Error("D3D8 bound shader deletion");

  const texture = (width, pixels) => {
    const image=dev("create_image",{spec:{desc:{width,height:1,format:"argb8888"},pool:"managed",lockable:true}}).value;
    const lease=dev("lock_image",{image}).value;
    lease.pixels.bytes.set(pixels);
    dev("unlock_image",{image,token:lease.token,pixels:lease.pixels});
    return image;
  };
  d8("set_vertex_shader", {value:0x62}); // XYZ, point size, diffuse
  dev("set_texture",{slot:0,texture:texture(1,[255,0,255,255])});
  dev("set_texture",{slot:1,texture:texture(2,[0,0,255,255, 255,0,0,255])});
  const stage=(state,value)=>dev("set_texture_stage_state",{stage:1,state,value});
  stage(7,0x3f400000); // bump 00 = .75
  stage(22,0x3f000000); // luminance scale .5
  const bump=d8("create_pixel_shader",{function:words([0xffff0101,66,0xb00f0000,68,0xb00f0001,0xb0e40000,1,0x800f0000,0xb0e40001,0xffff])});
  d8("set_pixel_shader",{value:bump});
  image=await drawPoint();
  expectPixel(image,16,16,[0,0,128]);
  stage(7,0);
  image=await drawPoint();
  expectPixel(image,16,16,[128,0,0]);

  // With point sprites enabled the implicit coordinates cover the full texture.
  const sample=d8("create_pixel_shader",{function:words([0xffff0101,66,0xb00f0000,1,0x800f0000,0xb0e40000,0xffff])});
  d8("set_pixel_shader",{value:sample});
  dev("set_texture",{slot:0,texture:texture(2,[0,0,255,255, 255,0,0,255])});
  dev("set_render_state",{state:156,value:1});
  image=await drawPoint();
  expectPixel(image,13,16,[255,0,0]);
  expectPixel(image,18,16,[0,0,255]);
  dev("set_render_state",{state:156,value:0});
  dev("set_texture",{slot:0,texture:texture(1,[0,0,192,255])});
  const dependent=d8("create_pixel_shader",{function:words([
    0xffff0104,66,0x800f0000,0xb0e40000, // texld r0, t0
    0xfffd,66,0x800f0001,0x80e40000, // phase; texld r1, r0
    1,0x800f0000,0x80e40001,0xffff])});
  d8("set_pixel_shader",{value:dependent});
  image=await drawPoint();
  expectPixel(image,16,16,[0,0,255]);
}
