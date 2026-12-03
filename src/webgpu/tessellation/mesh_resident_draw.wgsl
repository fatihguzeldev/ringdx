var<workgroup> resident_vertices: array<array<vec4u, 32>, 3>;
var<workgroup> resident_raster: SoftwarePrimitive;

fn software_vertex(primitive: u32, corner: u32, slot: u32) -> vec4u {
    return resident_vertices[min(corner, SOFTWARE_CORNERS - 1u)][slot];
}

fn software_raster_primitive(item: u32, row: u32, instance: u32, subprimitive: u32) -> SoftwarePrimitive {
    // Other lanes can still be interpolating the previous primitive.
    workgroupBarrier();
    if resident_lane == 0u {
        for (var corner = 0u; corner < RESIDENT_DOMAIN_CORNERS; corner++) {
            resident_domain_vertex(subprimitive, corner);
            var outputs: array<vec4u, 32>;
            for (var slot = 0u; slot < RESIDENT_DOMAIN_REGISTERS; slot++) {
                outputs[slot] = domain_output[slot];
            }
            resident_vertices[corner] = outputs;
        }
        resident_raster = software_build_primitive(resident_patch_id);
    }
    return workgroupUniformLoad(&resident_raster);
}
