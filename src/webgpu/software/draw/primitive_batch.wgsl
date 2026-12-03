fn software_raster_batch(item: u32, row: u32, instance: u32, subprimitive: u32) -> u32 {
    return 1u;
}

fn software_raster_output(item: u32, row: u32, instance: u32, subprimitive: u32,
                          emitted: u32) -> SoftwarePrimitive {
    return software_raster_primitive(item, row, instance, subprimitive);
}
