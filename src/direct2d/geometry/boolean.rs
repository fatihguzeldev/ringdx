//! Normalize each operand under its own fill rule before combining contours.
use super::*;
use i_overlay::{
    core::{fill_rule::FillRule, overlay_rule::OverlayRule},
    float::{relate::FloatPredicateOverlay, simplify::SimplifyShape, single::SingleFloatOverlay},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Combine {
    Union,
    Intersect,
    Xor,
    Exclude,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Relation {
    Disjoint,
    IsContained,
    Contains,
    Overlap,
}

type Shapes = Vec<Vec<Vec<[f64; 2]>>>;

impl Geometry {
    fn contours(&self, tolerance: f32) -> Result<Shapes> {
        let fill = match self.fill_mode()? {
            FillMode::Alternate => FillRule::EvenOdd,
            FillMode::Winding => FillRule::NonZero,
        };
        let contours: Vec<Vec<_>> = self
            .flattened(tolerance)?
            .iter()
            .filter(|line| line.filled && line.points.len() >= 3)
            .map(|line| line.points.iter().map(|p| p.map(f64::from)).collect())
            .collect();
        Ok(contours.simplify_shape_as::<i64>(fill))
    }

    fn from_contours(factory: &Factory, shapes: Shapes) -> Result<Self> {
        let result = factory.create_path_geometry();
        let mut sink = result.open()?;
        sink.set_fill_mode(FillMode::Winding);
        for contour in shapes.into_iter().flatten() {
            let Some((first, remaining)) = contour.split_first() else {
                continue;
            };
            sink.begin_figure(first.map(|x| x as f32), true);
            for p in remaining {
                sink.add_line(p.map(|x| x as f32));
            }
            sink.end_figure(true);
        }
        sink.close()?;
        Ok(result)
    }

    pub fn outline(&self, tolerance: f32) -> Result<Self> {
        Self::from_contours(self.factory(), self.contours(tolerance)?)
    }

    pub fn combine(&self, other: &Self, mode: Combine, tolerance: f32) -> Result<Self> {
        if !self.factory().same_object(other.factory()) {
            return Err(Error::WRONG_FACTORY);
        }
        let rule = match mode {
            Combine::Union => OverlayRule::Union,
            Combine::Intersect => OverlayRule::Intersect,
            Combine::Xor => OverlayRule::Xor,
            Combine::Exclude => OverlayRule::Difference,
        };
        let result = self.contours(tolerance)?.overlay_as::<i64>(
            &other.contours(tolerance)?,
            rule,
            FillRule::NonZero,
        );
        Self::from_contours(self.factory(), result)
    }

    pub fn compare(&self, other: &Self, tolerance: f32) -> Result<Relation> {
        if !self.factory().same_object(other.factory()) {
            return Err(Error::WRONG_FACTORY);
        }
        let a = self.contours(tolerance)?;
        let b = other.contours(tolerance)?;
        type Predicate = FloatPredicateOverlay<[f64; 2], i64>;
        Ok(
            if a.is_empty() || b.is_empty() || !Predicate::from_subj_and_clip(&a, &b).intersects() {
                Relation::Disjoint
            } else if Predicate::from_subj_and_clip(&a, &b).within() {
                Relation::IsContained
            } else if Predicate::from_subj_and_clip(&b, &a).within() {
                Relation::Contains
            } else {
                Relation::Overlap
            },
        )
    }

    pub fn widen_transformed(
        &self,
        width: f32,
        style: Option<&StrokeStyle>,
        world: Matrix,
        tolerance: f32,
    ) -> Result<Self> {
        let (before, after) = StrokeTransform::split(style, world, Matrix::IDENTITY);
        if before != Matrix::IDENTITY {
            self.factory()
                .create_transformed_geometry(self, before)?
                .widen(width, style, tolerance)
        } else {
            let widened = self.widen(width, style, tolerance)?;
            if after == Matrix::IDENTITY {
                Ok(widened)
            } else {
                self.factory().create_transformed_geometry(&widened, after)
            }
        }
    }

    pub fn widen(&self, width: f32, style: Option<&StrokeStyle>, tolerance: f32) -> Result<Self> {
        let mesh = self.tessellate(tolerance, Some((width, style)))?;
        let triangles: Vec<_> = mesh
            .triangles()
            .map(|mut tri| {
                if mesh::cross(tri[0], tri[1], tri[2]) < 0. {
                    tri.swap(0, 1);
                }
                tri.map(|p| p.map(f64::from)).to_vec()
            })
            .collect();
        Self::from_contours(
            self.factory(),
            triangles.simplify_shape_as::<i64>(FillRule::NonZero),
        )
    }
}
