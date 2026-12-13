//! Shaping and wrapping run in inline/cross-axis coordinates. Convert exactly
//! once at drawing and hit-test boundaries, retaining logical UTF-16 ranges.
use super::*;
use icu_properties::{CodePointMapData, props::VerticalOrientation};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VerticalFlow {
    LeftToRight,
    RightToLeft,
}

impl TextFormat {
    pub(super) fn axes(&self, [width, height]: [f32; 2]) -> [f32; 2] {
        if self.vertical_flow.is_some() {
            [height, width]
        } else {
            [width, height]
        }
    }

    pub(super) fn upright(&self, text: &[u16]) -> bool {
        self.vertical_flow.is_some() && TextAnalyzer::upright(text, self.stacked)
    }
}
impl TextAnalyzer {
    pub(crate) fn upright(text: &[u16], stacked: bool) -> bool {
        use unicode_script::UnicodeScript;
        let Some(ch) = crate::directwrite::analysis::scalars(text).next() else {
            return false;
        };
        // Stacking connected scripts would split joining strokes.
        if stacked {
            return !matches!(
                ch.script(),
                Script::Arabic | Script::Syriac | Script::Phags_Pa | Script::Ogham
            );
        }
        !matches!(
            CodePointMapData::<VerticalOrientation>::new().get(ch),
            VerticalOrientation::Rotated
        )
    }
}

impl TextLayout {
    pub(super) fn map_point(&self, [u, v]: [f32; 2]) -> [f32; 2] {
        match self.format.vertical_flow {
            Some(VerticalFlow::RightToLeft) => [self.height - v, u],
            Some(VerticalFlow::LeftToRight) => [v, u],
            None => [u, v],
        }
    }
    pub(super) fn logical(&self, [x, y]: [f32; 2]) -> [f32; 2] {
        match self.format.vertical_flow {
            Some(VerticalFlow::RightToLeft) => [y, self.height - x],
            Some(VerticalFlow::LeftToRight) => [y, x],
            None => [x, y],
        }
    }
    pub(super) fn map_hit(&self, mut hit: Hit) -> Hit {
        if let Some(flow) = self.format.vertical_flow {
            let [left, top] = self.map_point([hit.left, hit.top]);
            hit.left = if flow == VerticalFlow::RightToLeft {
                left - hit.height
            } else {
                left
            };
            hit.top = top;
            std::mem::swap(&mut hit.width, &mut hit.height);
            hit.vertical = true;
        }
        hit
    }
}

impl TextAnalyzer {
    /// DWrite glyph outlines for sideways runs already rotate counter-clockwise.
    /// Rotate the baseline one extra quadrant to place the ink at the requested angle.
    pub fn orientation_transform(angle: u32, sideways: bool, [x, y]: [f32; 2]) -> Result<[f32; 6]> {
        if angle > 3 {
            return Err(Error::INVALID_ARGUMENT);
        }
        let [c, s] = [[1., 0.], [0., 1.], [-1., 0.], [0., -1.]]
            [((angle + u32::from(sideways)) % 4) as usize];
        let matrix = [c, s, -s, c, x - x * c + y * s, y - y * c - x * s];
        if !matrix.into_iter().all(f32::is_finite) {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(matrix)
    }
}
