use crate::shaders::dxbc::UAV_SLOTS;

pub(super) const D3D11_MIN_ATOMIC_RESOURCE_BYTES: u64 = 128 << 20;

pub(super) fn fits_all_stages(binding_bytes: u64, storage_bindings: u32) -> bool {
    // The raster path also needs geometry, attachment, counter and query
    // storage. Buffer and texture UAVs have separate arenas, so reserve
    // one more binding for a partial bank when both are present.
    const RASTER_BINDINGS: u32 = 6;
    let banks = storage_bindings.saturating_sub(RASTER_BINDINGS + 1);
    let views = binding_bytes / D3D11_MIN_ATOMIC_RESOURCE_BYTES;
    views.min(UAV_SLOTS as u64) * u64::from(banks) >= UAV_SLOTS as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grants_fit_every_split_of_typed_and_buffer_uavs() {
        for (bytes, bindings) in [(0xffff_fffc, 10), (0x7fff_fffc, 12), (1 << 30, 15)] {
            assert!(fits_all_stages(bytes, bindings));
            assert!(!fits_all_stages(bytes, bindings - 1));
            let capacity = bytes / D3D11_MIN_ATOMIC_RESOURCE_BYTES;
            for textures in 0..=UAV_SLOTS as u64 {
                let buffers = UAV_SLOTS as u64 - textures;
                let banks = textures.div_ceil(capacity) + buffers.div_ceil(capacity);
                assert!(banks + 6 <= u64::from(bindings));
            }
        }
        assert!(fits_all_stages(0x7fff_fffc, 44));
        assert!(!fits_all_stages(D3D11_MIN_ATOMIC_RESOURCE_BYTES - 4, 136));
        assert!(!fits_all_stages(0xffff_fffc, 0));
    }
}
