/// Six independently chosen instructions give 4^6 different executable shaders.
pub fn pixel_function(variant: u16) -> Vec<u8> {
    assert!(variant < 4096);
    let mut code = vec![0xffff0101, 1, 0x800f0000, 0x90e40000]; // mov r0,v0
    for i in 0..6 {
        let op = match (variant >> (2 * i)) & 3 {
            0 => 2,
            1 => 3,
            2 => 5,
            _ => 18,
        }; // add/sub/mul/lrp
        code.extend([op, 0x800f0000, 0x80e40000, 0xa0e40000 + i]);
        if op == 18 {
            code.push(0x90e40000)
        }
    }
    code.push(0xffff);
    code.into_iter().flat_map(u32::to_le_bytes).collect()
}
