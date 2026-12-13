use super::*;

#[derive(Clone, PartialEq)]
pub enum Value {
    Clsid([u8; 16]),
    Text(String),
    Array(u32),
    Bool(bool),
    Uint(u32),
    Float(f32),
    Vector(Point),
    Color(Rect),
    Blob(Rc<[f32]>),
    Enum(u32),
    Matrix(Matrix),
    ColorMatrix([f32; 20]),
    LookupTable3D(Option<super::super::LookupTable3D>),
    ColorContext(Option<super::super::ColorContext>),
}

impl Value {
    pub fn property_type(&self) -> u32 {
        match self {
            Self::Clsid(_) => 13,
            Self::Text(_) => 1,
            Self::Array(_) => 12,
            Self::Bool(_) => 2,
            Self::Uint(_) => 3,
            Self::Float(_) => 5,
            Self::Vector(_) => 6,
            Self::Color(_) => 8,
            Self::Blob(_) => 9,
            Self::Enum(_) => 11,
            Self::Matrix(_) => 14,
            Self::ColorMatrix(_) => 17,
            Self::LookupTable3D(_) => 10,
            Self::ColorContext(_) => 18,
        }
    }
}

pub(super) struct Property {
    pub name: String,
    pub value: Value,
    min: f32,
    max: f32,
}

impl Property {
    pub(super) fn new(name: &str, value: Value) -> Self {
        Self {
            name: name.into(),
            value,
            min: f32::MIN,
            max: f32::MAX,
        }
    }
    fn limit(mut self, min: f32, max: f32) -> Self {
        self.min = min;
        self.max = max;
        self
    }
    pub(super) fn bounds(&self) -> (Value, Value) {
        let bound = |v| match self.value {
            Value::Enum(_) => Value::Enum(v as u32),
            Value::Uint(_) => Value::Uint(v as u32),
            Value::Bool(_) => Value::Bool(v > 0.),
            Value::Vector(_) => Value::Vector([v; 2]),
            Value::Color(_) => Value::Color([v; 4]),
            Value::Float(_) => Value::Float(v),
            _ => self.value.clone(),
        };
        (bound(self.min), bound(self.max))
    }
    pub fn check(&self, device: &Device, value: &Value) -> Result<()> {
        use Value::*;
        let valid = |x: &f32| (self.min..=self.max).contains(x);
        if value.property_type() != self.value.property_type()
            || !match value {
                Float(f) => valid(f),
                Bool(_) => true,
                Text(_) | Array(_) | Clsid(_) => false,
                Enum(e) | Uint(e) => valid(&(*e as f32)),
                Vector(a) => a.iter().all(valid),
                Color(a) => a.iter().all(valid),
                Blob(a) => (1..=65536).contains(&a.len()) && a.iter().all(valid),
                Matrix(m) => m.0.iter().all(valid),
                ColorMatrix(a) => a.iter().all(valid),
                LookupTable3D(table) => {
                    if let Some(table) = table {
                        device.validate(table.device())?;
                    }
                    true
                }
                ColorContext(c) => {
                    if let Some(c) = c {
                        device.validate(c.device())?;
                    }
                    true
                }
            }
        {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(())
    }
}

impl Kind {
    pub fn input_range(self) -> std::ops::RangeInclusive<u32> {
        match self {
            Self::Composite => 1..=u32::MAX,
            Self::ArithmeticComposite | Self::Blend => 2..=2,
            _ => 1..=1,
        }
    }
    pub(super) fn defaults(self) -> Vec<Property> {
        use Property as P;
        use Value::{Blob, Bool, Color, Float, Uint, Vector};
        let e = |name, n, max| P::new(name, Value::Enum(n)).limit(0., max);
        let border = || e("BorderMode", 0, 1.);
        let interp = || e("InterpolationMode", 1, 5.);
        let sharp = || P::new("Sharpness", Float(0.)).limit(0., 1.);
        let rect = || P::new("Rect", Color([f32::MIN, f32::MIN, f32::MAX, f32::MAX]));
        let clamp = || P::new("ClampOutput", Bool(false));
        let alpha = || e("AlphaMode", 1, 2.).limit(1., 2.);
        let sigma = |name| P::new(name, Float(3.)).limit(0., 250.);
        let opt = || e("Optimization", 1, 2.);
        match self {
            Self::GaussianBlur => vec![sigma("StandardDeviation"), opt(), border()],
            Self::Shadow => vec![
                sigma("BlurStandardDeviation"),
                P::new("Color", Color([0., 0., 0., 1.])),
                opt(),
            ],
            Self::Border => vec![e("EdgeModeX", 0, 2.), e("EdgeModeY", 0, 2.)],
            Self::Composite => vec![e("Mode", 0, 12.)],
            Self::Blend => vec![e("Mode", 0, 25.)],
            Self::Saturation => vec![P::new("Saturation", Float(0.5)).limit(0., 2.)],
            Self::Opacity => vec![P::new("Opacity", Float(1.)).limit(0., 1.)],
            Self::ColorMatrix => vec![
                P::new(
                    "ColorMatrix",
                    Value::ColorMatrix([
                        1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0.,
                        0.,
                    ]),
                ),
                alpha(),
                clamp(),
            ],
            Self::LookupTable3D => vec![P::new("Lut", Value::LookupTable3D(None)), alpha()],
            Self::ColorManagement => vec![
                P::new("SourceColorContext", Value::ColorContext(None)),
                e("SourceRenderingIntent", 0, 3.),
                P::new("DestinationColorContext", Value::ColorContext(None)),
                e("DestinationRenderingIntent", 0, 3.),
                alpha(),
                e("Quality", 1, 2.),
            ],
            Self::ArithmeticComposite => {
                vec![P::new("Coefficients", Color([1., 0., 0., 0.])), clamp()]
            }
            Self::Affine => vec![
                interp(),
                border(),
                P::new("TransformMatrix", Value::Matrix(Matrix::IDENTITY)),
                sharp(),
            ],
            Self::Crop => vec![rect(), border()],
            Self::Tile => vec![rect()],
            Self::Scale => vec![
                P::new("Scale", Vector([1., 1.])).limit(f32::MIN_POSITIVE, f32::MAX),
                P::new("CenterPoint", Vector([0., 0.])),
                interp(),
                border(),
                sharp(),
            ],
            Self::Premultiply | Self::UnPremultiply => vec![],
            Self::ConvolveMatrix => vec![
                P::new("KernelUnitLength", Vector([1., 1.])).limit(0.01, 100.),
                e("ScaleMode", 1, 5.),
                P::new("KernelSizeX", Uint(3)).limit(1., 100.),
                P::new("KernelSizeY", Uint(3)).limit(1., 100.),
                P::new(
                    "KernelMatrix",
                    Blob(Rc::from([0., 0., 0., 0., 1., 0., 0., 0., 0.])),
                ),
                P::new("Divisor", Float(1.)),
                P::new("Bias", Float(0.)),
                P::new("KernelOffset", Vector([0., 0.])),
                P::new("PreserveAlpha", Bool(false)),
                border(),
                clamp(),
            ],
            Self::LinearTransfer
            | Self::GammaTransfer
            | Self::DiscreteTransfer
            | Self::TableTransfer => {
                let mut props = Vec::new();
                for c in ["Red", "Green", "Blue", "Alpha"] {
                    let mut add = |name: &str, v| props.push(P::new(&format!("{c}{name}"), v));
                    match self {
                        Self::GammaTransfer => {
                            add("Amplitude", Float(1.));
                            add("Exponent", Float(1.));
                            add("Offset", Float(0.))
                        }
                        Self::LinearTransfer => {
                            add("YIntercept", Float(0.));
                            add("Slope", Float(1.))
                        }
                        _ => add("Table", Blob(Rc::from([0., 1.]))),
                    }
                    add("Disable", Bool(false));
                }
                props.push(clamp());
                props
            }
        }
    }
}
