var<workgroup> geometry_batch_count: u32;
var<workgroup> geometry_batch_raster: SoftwarePrimitive;

fn software_vertex(primitive: u32, corner: u32, slot: u32) -> vec4u {
    return geometry_raster_vertex(corner, slot);
}

fn software_raster_batch(item: u32, row: u32, instance: u32, subprimitive: u32) -> u32 {
    // Every lane has finished reading the previous domain primitive's GS outputs.
    storageBarrier();
    if resident_lane == 0u {
        reset_geometry_output();
        for (var corner = 0u; corner < dx_geom_corners; corner++) {
            resident_domain_vertex(subprimitive, corner);
            geometry_capture_domain(corner);
        }
        resident_geometry(resident_patch_id);
        geometry_batch_count = geometry_primitives;
    }
    storageBarrier();
    return workgroupUniformLoad(&geometry_batch_count);
}

fn software_raster_output(item: u32, row: u32, instance: u32, subprimitive: u32, emitted: u32) -> SoftwarePrimitive {
    geometry_select_primitive(emitted);
    if resident_lane == 0u { geometry_batch_raster = software_build_primitive(resident_patch_id); }
    return workgroupUniformLoad(&geometry_batch_raster);
}

fn software_geometry_invocations_per_input() -> u32 { return dx_geom_instances; }

fn software_geometry_primitives(rasterized: u32) -> u32 {
    return rasterized + geometry_other_primitives;
}
