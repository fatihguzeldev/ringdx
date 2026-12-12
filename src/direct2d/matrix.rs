pub type Point = [f32; 2];
/// Left, top, right, bottom.
pub type Rect = [f32; 4];

/// D2D1_MATRIX_3X2_F, applied to row vectors.
#[repr(transparent)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Matrix(pub [f32; 6]);

impl Default for Matrix {
    fn default() -> Self {
        Self::IDENTITY
    }
}
impl Matrix {
    pub const IDENTITY: Self = Self([1., 0., 0., 1., 0., 0.]);
    pub fn translation([x, y]: Point) -> Self {
        Self([1., 0., 0., 1., x, y])
    }
    pub fn scale([x, y]: Point) -> Self {
        Self([x, 0., 0., y, 0., 0.])
    }
    pub fn rotate(degrees: f32, [x, y]: Point) -> Self {
        let (s, c) = degrees.to_radians().sin_cos();
        Self([c, s, -s, c, x - x * c + y * s, y - x * s - y * c])
    }
    pub fn skew([horizontal, vertical]: Point, [x, y]: Point) -> Self {
        let u = horizontal.to_radians().tan();
        let v = vertical.to_radians().tan();
        Self([1., v, u, 1., -y * u, -x * v])
    }
    pub fn point(self, [x, y]: Point) -> Point {
        let [a, b, c, d, e, f] = self.0;
        [x * a + y * c + e, x * b + y * d + f]
    }
    pub fn then(self, next: Self) -> Self {
        let [a, b, c, d, e, f] = self.0;
        let [u, v, w, x, _, _] = next.0;
        let [tx, ty] = next.point([e, f]);
        Self([
            a * u + b * w,
            a * v + b * x,
            c * u + d * w,
            c * v + d * x,
            tx,
            ty,
        ])
    }
    pub fn bounds(self, [l, t, r, b]: Rect) -> Rect {
        let [x, y] = self.point([l, t]);
        let mut out = [x, y, x, y];
        for [x, y] in [[l, b], [r, t], [r, b]].map(|p| self.point(p)) {
            out = [out[0].min(x), out[1].min(y), out[2].max(x), out[3].max(y)];
        }
        out
    }
    pub fn inverse(self) -> Option<Self> {
        let [a, b, c, d, e, f] = self.0.map(f64::from);
        let det = a * d - b * c;
        if det == 0. || !det.is_finite() {
            return None;
        }
        let inv = [d, -b, -c, a, c * f - d * e, b * e - a * f].map(|v| (v / det) as f32);
        inv.into_iter().all(f32::is_finite).then_some(Self(inv))
    }
    pub fn invert(&mut self) -> bool {
        let Some(inv) = self.inverse() else {
            return false;
        };
        *self = inv;
        true
    }
}

#[test]
fn row_order_pivots_and_failed_inverse_preserve_input() {
    let pivot = [3., 5.];
    let near =
        |a: Point, b: Point| assert!(a.into_iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-5));
    let r = Matrix::rotate(90., pivot);
    near(r.point([5., 5.]), [3., 7.]);
    let k = Matrix::skew([45., 0.], pivot);
    near(k.point(pivot), pivot);
    let m = r.then(k);
    near(m.point([5., 5.]), [5., 7.]);
    near(m.inverse().unwrap().point([5., 7.]), [5., 5.]);
    let mut singular = Matrix([1., 2., 2., 4., -1., 3.]);
    let original = singular;
    assert!(!singular.invert());
    assert_eq!(singular, original);
}
