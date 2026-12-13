//! A factory returns a snapshot of the same property definitions used by
//! live effect nodes. These lookups never allocate a rendering device.
use super::*;

const USER: u32 = 0x8000_0000;
const NAMES: [&str; 10] = [
    "CLSID",
    "DisplayName",
    "Author",
    "Category",
    "Description",
    "Inputs",
    "Cached",
    "Precision",
    "MinInputs",
    "MaxInputs",
];

pub(super) fn builtin_name(index: u32) -> Option<&'static str> {
    NAMES.get(index.checked_sub(USER)? as usize).copied()
}

pub(super) fn builtin_index(name: &str) -> Option<u32> {
    NAMES
        .iter()
        .position(|&n| n == name)
        .map(|i| USER + i as u32)
}

impl Kind {
    pub(super) fn builtin(self, index: u32, inputs: u32) -> Option<Value> {
        Some(match index {
            USER => Value::Clsid(self.clsid()),
            0x80000001 => Value::Text(self.display_name().into()),
            0x80000002 => Value::Text("Microsoft Corporation".into()),
            0x80000003 => Value::Text(
                match self {
                    Self::Composite | Self::Blend | Self::ArithmeticComposite => "Composite",
                    Self::Affine | Self::Border | Self::Crop | Self::Scale | Self::Tile => {
                        "Transform"
                    }
                    Self::GaussianBlur | Self::ConvolveMatrix | Self::Shadow => "Blur",
                    _ => "Color",
                }
                .into(),
            ),
            0x80000004 => Value::Text(self.display_name().into()),
            0x80000005 => Value::Array(inputs),
            CACHED => Value::Bool(false),
            PRECISION => Value::Enum(0),
            MIN_INPUTS => Value::Uint(*self.input_range().start()),
            MAX_INPUTS => Value::Uint(*self.input_range().end()),
            _ => return None,
        })
    }
    pub(super) fn initial_inputs(self) -> u32 {
        if self == Self::Composite {
            2
        } else {
            *self.input_range().start()
        }
    }
    fn display_name(self) -> &'static str {
        match self {
            Self::LookupTable3D => "3D Lookup Table",
            Self::ColorManagement => "Color Management",
            Self::ColorMatrix => "Color Matrix",
            Self::DiscreteTransfer => "Discrete Transfer",
            Self::GammaTransfer => "Gamma Transfer",
            Self::LinearTransfer => "Linear Transfer",
            Self::TableTransfer => "Table Transfer",
            Self::Opacity => "Opacity",
            Self::Premultiply => "Premultiply",
            Self::Saturation => "Saturation",
            Self::UnPremultiply => "Unpremultiply",
            Self::ArithmeticComposite => "Arithmetic Composite",
            Self::Blend => "Blend",
            Self::Composite => "Composite",
            Self::Affine => "2D Affine Transform",
            Self::Border => "Border",
            Self::Crop => "Crop",
            Self::Scale => "Scale",
            Self::Tile => "Tile",
            Self::ConvolveMatrix => "Convolve Matrix",
            Self::GaussianBlur => "Gaussian Blur",
            Self::Shadow => "Shadow",
        }
    }
    pub fn metadata(self) -> Metadata {
        Metadata {
            kind: Some(self),
            values: self.defaults(),
            base: 0,
        }
    }
}

pub struct Metadata {
    kind: Option<Kind>,
    values: Vec<Property>,
    base: u32,
}

pub trait Properties {
    fn property_count(&self) -> u32;
    fn property_name(&self, index: u32) -> Result<String>;
    fn property_index(&self, name: &str) -> Option<u32>;
    fn value(&self, index: u32) -> Result<Value>;
    fn subproperties(&self, index: u32) -> Result<Option<Metadata>>;
    fn set_value(&self, _index: u32, _value: Value) -> Result<()> {
        Err(Error::INVALID_PROPERTY)
    }
}

impl Properties for Metadata {
    fn property_count(&self) -> u32 {
        if self.base == 0 {
            self.values.len() as u32
        } else {
            0
        }
    }
    fn property_name(&self, index: u32) -> Result<String> {
        if self.kind.is_some()
            && let Some(name) = builtin_name(index)
        {
            return Ok(name.into());
        }
        self.item(index).map(|p| p.name.clone())
    }
    fn property_index(&self, name: &str) -> Option<u32> {
        if self.kind.is_some()
            && let Some(index) = builtin_index(name)
        {
            return Some(index);
        }
        self.values
            .iter()
            .position(|v| v.name == name)
            .map(|i| self.base + i as u32)
    }
    fn value(&self, index: u32) -> Result<Value> {
        if let Some(kind) = self.kind
            && let Some(value) = kind.builtin(index, kind.initial_inputs())
        {
            return Ok(value);
        }
        self.item(index).map(|p| p.value.clone())
    }
    fn subproperties(&self, index: u32) -> Result<Option<Metadata>> {
        let Some(kind) = self.kind else {
            self.item(index)?;
            return Ok(None);
        };
        if index == 0x80000005 {
            return Ok(Some(inputs(kind.initial_inputs())));
        }
        if builtin_name(index).is_some() {
            return Ok(None);
        }
        let property = self.item(index)?;
        let mut values = vec![
            Property::new("DisplayName", Value::Text(property.name.clone())),
            Property::new("IsReadOnly", Value::Bool(false)),
        ];
        let bounds = property.bounds();
        for (name, value) in [
            ("Min", bounds.0),
            ("Max", bounds.1),
            ("Default", property.value.clone()),
        ] {
            values.push(Property::new(name, value));
        }
        Ok(Some(Metadata {
            kind: None,
            values,
            base: USER,
        }))
    }
}
impl Metadata {
    fn item(&self, index: u32) -> Result<&Property> {
        index
            .checked_sub(self.base)
            .and_then(|i| self.values.get(i as usize))
            .ok_or(Error::INVALID_PROPERTY)
    }
}
fn inputs(count: u32) -> Metadata {
    let values = (0..count)
        .map(|i| {
            let name = format!("Source{i}");
            Property::new(&name, Value::Text(name.clone()))
        })
        .collect();
    Metadata {
        kind: None,
        values,
        base: 0,
    }
}

impl Properties for Effect {
    fn property_count(&self) -> u32 {
        self.property_count()
    }
    fn property_name(&self, index: u32) -> Result<String> {
        self.property_name(index)
    }
    fn property_index(&self, name: &str) -> Option<u32> {
        self.property_index(name)
    }
    fn value(&self, index: u32) -> Result<Value> {
        self.value(index)
    }
    fn set_value(&self, index: u32, value: Value) -> Result<()> {
        self.set_value(index, value)
    }
    fn subproperties(&self, index: u32) -> Result<Option<Metadata>> {
        if index == 0x80000005 {
            return Ok(Some(inputs(self.input_count())));
        }
        self.kind().metadata().subproperties(index)
    }
}
