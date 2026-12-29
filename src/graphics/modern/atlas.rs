//! Row-major placement for dense sampled planes. A shader addresses the
//! original plane. Only the final texel address crosses physical sheets.

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Sheets {
    pub edge: u32,
    pub layers: u32,
}

impl Sheets {
    // A 256² rgba32uint sheet is 1 MiB. Increase the edge only when the
    // layer budget demands it. Small allocations use rectangle packing.
    pub const PREFERRED: u32 = 256;

    pub fn covering(texels: u64, limit: u32, layers: u32) -> Option<Self> {
        if texels == 0 || layers == 0 || limit == 0 {
            return None;
        }
        let maximum = 1 << limit.ilog2();
        let mut edge = Self::PREFERRED.min(maximum);
        loop {
            let depth = texels.div_ceil(u64::from(edge).pow(2));
            if depth <= u64::from(layers) {
                return Some(Self {
                    edge,
                    layers: depth as u32,
                });
            }
            if edge == maximum {
                return None;
            }
            edge *= 2;
        }
    }

    // Keep the layer separate from the within-sheet offset, even for
    // atlases whose total texel count would overflow a shader u32.
    #[cfg(any(test, target_arch = "wasm32"))]
    pub fn placement(self, first: u64) -> [u32; 4] {
        let area = u64::from(self.edge).pow(2);
        debug_assert!(first < area * u64::from(self.layers));
        [
            (first % area) as u32,
            0,
            (first / area) as u32,
            0xc000_0000 | self.edge.ilog2(),
        ]
    }
}

#[test]
fn crossing_a_sheet_preserves_the_next_plane_and_respects_granted_limits() {
    let area = 128u64.pow(2);
    for (texels, layers) in [(area - 1, 1), (area, 1), (area + 1, 2), (3 * area, 3)] {
        let sheets = Sheets::covering(texels, 128, 3).unwrap();
        assert_eq!(sheets, Sheets { edge: 128, layers });
        let end = sheets.placement(texels - 1);
        assert_eq!(
            end,
            [((texels - 1) % area) as u32, 0, layers - 1, 0xc000_0007]
        );
    }
    assert!(Sheets::covering(3 * area + 1, 128, 3).is_none());
    assert!(Sheets::covering(1, 128, 0).is_none());
    assert!(Sheets::covering(1, 0, 1).is_none());
    let large = Sheets::covering((1u64 << 32) + 1, 16384, 2048).unwrap();
    assert_eq!(
        large,
        Sheets {
            edge: 2048,
            layers: 1025
        }
    );
    assert_eq!(large.placement(1u64 << 32), [0, 0, 1024, 0xc000_000b]);
}
