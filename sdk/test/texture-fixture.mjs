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
