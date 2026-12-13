//! Dimension split for linear 64-lane kernels. Consecutive rows advance
//! by the dispatched X count, including inactive workgroups in the tail.
use crate::graphics::RenderError;

pub(super) fn grid(count: u32, limit: u32) -> Result<[u32; 2], RenderError> {
    let groups = count.div_ceil(64);
    if groups == 0 || limit == 0 {
        return Err(RenderError::InvalidCall);
    }
    if groups <= limit {
        return Ok([groups, 1]);
    }
    let y = groups.div_ceil(limit);
    if y > limit {
        return Err(RenderError::Unsupported);
    }
    // Spread work evenly so crossing the X limit by one group
    // doesn't nearly double the dispatch.
    Ok([groups.div_ceil(y), y])
}

#[test]
fn counted_indirect_one_parent_windows_cross_the_portable_x_limit() {
    // At one parent per window there are exactly 65,536 full groups.
    let limit = 65_535;
    let count = 1 << 22;
    let [x, y] = grid(count, limit).unwrap();
    assert_eq!([x, y], [32_768, 2]);
    let last_record = (x * 64 - 1) + (y - 1) * x * 64;
    assert_eq!(last_record, count - 1);
    assert_eq!(grid(count + 1, limit).unwrap(), [32_769, 2]);
    assert_eq!(grid(count - 64, limit).unwrap(), [limit, 1]);
    assert!(grid(2 * 2 * 64 + 1, 2).is_err());
}
