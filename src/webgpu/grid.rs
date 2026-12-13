//! Dimension split for linear 64-lane kernels. Consecutive rows advance
//! by the dispatched X count, including inactive workgroups in the tail.
use crate::graphics::RenderError;

pub(super) fn grid(count: u32, limit: u32) -> Result<[u32; 2], RenderError> {
    let groups = count.div_ceil(64);
    let x = groups.min(limit);
    if x == 0 {
        return Err(RenderError::InvalidCall);
    }
    let y = groups.div_ceil(x);
    if y > limit {
        return Err(RenderError::Unsupported);
    }
    Ok([x, y])
}

#[test]
fn counted_indirect_one_parent_windows_cross_the_portable_x_limit() {
    // With one parent per window the last 64 records move onto row two.
    let limit = 65_535;
    let count = 1 << 22;
    let [x, y] = grid(count, limit).unwrap();
    assert_eq!([x, y], [limit, 2]);
    assert_eq!(count - x * 64, 64);
    assert_eq!(grid(count - 64, limit).unwrap(), [limit, 1]);
    assert!(grid(2 * 2 * 64 + 1, 2).is_err());
}
