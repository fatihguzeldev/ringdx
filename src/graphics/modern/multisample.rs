// DXGI format IDs in Microsoft's FL11.0 format table. The required 8× set is
// also required at 4×. The 128-bit RGBA formats add mandatory 4× only.
pub(crate) const REQUIRED_EIGHT_SAMPLE: &[u32] = &[
    10, 11, 12, 13, 14, 16, 17, 18, 20, 24, 25, 26, 28, 29, 30, 31, 32, 34, 35, 36, 37, 38, 40, 41,
    42, 43, 45, 49, 50, 51, 52, 54, 55, 56, 57, 58, 59, 61, 62, 63, 64, 65, 85, 87, 88, 91, 93,
];
pub(crate) const EXTRA_FOUR_SAMPLE: &[u32] = &[2, 3, 4];
pub(crate) const REQUIRED_MULTISAMPLE_LOAD: &[u32] = &[
    2, 3, 4, 6, 7, 8, 10, 11, 12, 13, 14, 16, 17, 18, 21, 22, 24, 25, 26, 28, 29, 30, 31, 32, 34,
    35, 36, 37, 38, 41, 42, 43, 46, 47, 49, 50, 51, 52, 54, 56, 57, 58, 59, 61, 62, 63, 64, 65, 85,
    87, 88, 91, 93,
];
pub(crate) const REQUIRED_MULTISAMPLE_RESOLVE: &[u32] = &[
    2, 6, 10, 11, 13, 16, 24, 26, 28, 29, 31, 34, 35, 37, 41, 49, 51, 54, 56, 58, 61, 63, 65, 85,
    86, 87, 88, 91, 93, 115,
];

/// Written byte intervals on a physical depth page, including any packed
/// mip tails. An absent interval is unwritten and None is the standard pattern.
pub(crate) type DepthRegions = Vec<(std::ops::Range<u32>, Option<SamplePositions>)>;

/// D3D12_SAMPLE_POSITION is a signed offset from the pixel center in
/// sixteenths. One byte per pair fits the complete 2x2 grid in one vec4u.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SamplePositions {
    samples: u8,
    pixels: u8,
    words: [u32; 4],
}

impl SamplePositions {
    pub(crate) fn len_for(samples: u32, pixels: u32) -> Option<usize> {
        match (samples, pixels) {
            (1 | 2 | 4 | 8 | 16, 1) | (1 | 2 | 4, 4) => Some((samples * pixels) as usize),
            _ => None,
        }
    }

    pub(crate) fn new(samples: u32, pixels: u32, positions: &[[i8; 2]]) -> Option<Self> {
        if positions.len() != Self::len_for(samples, pixels)? {
            return None;
        }
        let mut words = [0; 4];
        for (i, &[x, y]) in positions.iter().enumerate() {
            if !(-8..8).contains(&x) || !(-8..8).contains(&y) {
                return None;
            }
            let byte = ((x as u8) & 15) | ((y as u8) << 4);
            words[i / 4] |= u32::from(byte) << ((i % 4) * 8);
        }
        Some(Self {
            samples: samples as u8,
            pixels: pixels as u8,
            words,
        })
    }

    pub fn sample_count(&self) -> u32 {
        self.samples.into()
    }
    pub fn pixel_count(&self) -> u32 {
        self.pixels.into()
    }
    /// Low nibble X, high nibble Y, samples then pixels in row-major order.
    pub fn packed(&self) -> [u32; 4] {
        self.words
    }
}

#[test]
fn sample_positions_preserve_signed_nibbles_sample_order_and_parity() {
    let p = SamplePositions::new(
        4,
        4,
        &[
            [-8, 7],
            [7, -8],
            [0, 0],
            [-1, -1],
            [0, 1],
            [2, 3],
            [4, 5],
            [6, 7],
            [-8, 7],
            [7, -8],
            [0, 0],
            [-1, -1],
            [0, 1],
            [2, 3],
            [4, 5],
            [6, 7],
        ],
    )
    .unwrap();
    assert_eq!(p.packed(), [0xff008778, 0x76543210, 0xff008778, 0x76543210]);
    assert_eq!((p.sample_count(), p.pixel_count()), (4, 4));
    for (samples, pixels, len) in [
        (0, 1, 0),
        (1, 2, 2),
        (3, 1, 3),
        (8, 4, 32),
        (u32::MAX, u32::MAX, 1),
        (16, 1, 15),
    ] {
        assert!(SamplePositions::new(samples, pixels, &[[0, 0]; 32][..len]).is_none());
    }
    for bad in [[-9, 0], [0, -9], [8, 0], [0, 8]] {
        assert!(SamplePositions::new(1, 1, &[bad]).is_none());
    }
}
