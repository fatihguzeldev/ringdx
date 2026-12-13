//! Color contexts keep the original ICC bytes. A conversion is sampled once in
//! straight RGB. The effect pass handles alpha and trilinear lookup on the GPU.
use super::*;
mod profiles;
use moxcms::{ColorProfile, DataColorSpace, Layout, ToneReprCurve, TransformOptions};
pub use profiles::{ColorProfileSource, Gamma1, SimpleColorProfile};
use std::cell::RefCell;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum ColorSpace {
    Custom,
    Srgb,
    ScRgb,
}

#[derive(Clone)]
pub struct ColorContext(Rc<Context>);

struct Context {
    device: Device,
    space: ColorSpace,
    source: ColorProfileSource,
    bytes: Box<[u8]>,
    profile: ColorProfile,
}

fn gamma_profile(gamma: f32) -> ColorProfile {
    let mut color = ColorProfile::new_srgb();
    color.cicp = None;
    color.description = None;
    let curve = Some(ToneReprCurve::Parametric(vec![gamma]));
    color.red_trc = curve.clone();
    color.green_trc = curve.clone();
    color.blue_trc = curve;
    color
}

impl Device {
    pub fn create_color_context(&self, space: ColorSpace, bytes: &[u8]) -> Result<ColorContext> {
        let profile = match (space, bytes.is_empty()) {
            (ColorSpace::Srgb, true) => ColorProfile::new_srgb(),
            (ColorSpace::ScRgb, true) => gamma_profile(1.),
            (ColorSpace::Custom, false) if bytes.len() <= 16 * 1024 * 1024 => {
                let color =
                    ColorProfile::new_from_slice(bytes).map_err(|_| Error::INVALID_ARGUMENT)?;
                if color.color_space != DataColorSpace::Rgb {
                    return Err(Error::UNSUPPORTED);
                }
                color
            }
            _ => return Err(Error::INVALID_ARGUMENT),
        };
        Ok(ColorContext(Rc::new(Context {
            device: self.clone(),
            space,
            source: ColorProfileSource::Icc,
            bytes: bytes.into(),
            profile,
        })))
    }
}

impl ColorContext {
    pub(crate) fn weak_native(&self) -> std::rc::Weak<dyn std::any::Any> {
        Rc::<Context>::downgrade(&self.0)
    }
    pub fn device(&self) -> &Device {
        &self.0.device
    }
    pub fn color_space(&self) -> ColorSpace {
        self.0.space
    }
    pub fn profile(&self) -> &[u8] {
        &self.0.bytes
    }
    pub fn same_object(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

impl PartialEq for ColorContext {
    fn eq(&self, other: &Self) -> bool {
        self.same_object(other)
            || (self.source() == other.source()
                && self.color_space() == other.color_space()
                && self.profile() == other.profile())
    }
}

#[derive(Clone, PartialEq)]
pub(super) struct Conversion {
    pub source: Option<ColorContext>,
    pub destination: Option<ColorContext>,
    pub intents: [u32; 2],
    pub quality: u32,
}

#[derive(Default)]
pub(super) struct ColorCache(RefCell<Option<(Conversion, Rc<[Rect]>)>>);

impl ColorCache {
    pub fn lookup(&self, key: &Conversion) -> Result<Rc<[Rect]>> {
        if let Some((saved, table)) = &*self.0.borrow()
            && saved == key
        {
            return Ok(table.clone());
        }
        let table = key.sample()?;
        *self.0.borrow_mut() = Some((key.clone(), table.clone()));
        Ok(table)
    }
}

impl Conversion {
    pub fn size(&self) -> usize {
        match self.quality {
            0 => 17,
            1 => 33,
            _ => 65,
        }
    }

    fn sample(&self) -> Result<Rc<[Rect]>> {
        let input = self
            .source
            .as_ref()
            .map_or(ColorProfileSource::Icc, ColorContext::source);
        let output = self
            .destination
            .as_ref()
            .map_or(ColorProfileSource::Icc, ColorContext::source);
        let extended = input != ColorProfileSource::Icc || output != ColorProfileSource::Icc;
        if extended && self.quality != 2 {
            return Err(Error::INVALID_ARGUMENT);
        }
        let n = self.size();
        let count = n * n * n;
        let ramp = (0..n)
            .map(|i| input.decode(i as f32 / (n - 1) as f32))
            .collect::<Vec<_>>();
        let mut values = Vec::with_capacity(count * 3);
        for i in 0..count {
            for j in [i, i / n, i / n / n] {
                values.push(ramp[j % n]);
            }
        }
        let srgb = ColorProfile::new_srgb();
        let source = self.source.as_ref().map_or(&srgb, |c| &c.0.profile);
        let destination = self.destination.as_ref().map_or(&srgb, |c| &c.0.profile);
        let mut out = vec![0.; values.len()];
        let mut convert = |from: &ColorProfile, to: &ColorProfile, intent: u32| -> Result<()> {
            let options = TransformOptions {
                allow_extended_range_rgb_xyz: extended,
                rendering_intent: intent.try_into().map_err(|_| Error::INVALID_ARGUMENT)?,
                ..Default::default()
            };
            let transform = from
                .create_transform_f32(Layout::Rgb, to, Layout::Rgb, options)
                .map_err(|_| Error::INVALID_ARGUMENT)?;
            transform
                .transform(&values, &mut out)
                .map_err(|_| Error::INVALID_ARGUMENT)?;
            std::mem::swap(&mut values, &mut out);
            Ok(())
        };
        if self.intents[0] == self.intents[1] {
            convert(source, destination, self.intents[0])?;
        } else {
            let linear = gamma_profile(1.);
            convert(source, &linear, self.intents[0])?;
            convert(&linear, destination, self.intents[1])?;
        }
        if extended {
            for value in &mut values {
                *value = output.encode(*value);
            }
        }
        if !values.iter().all(|x| x.is_finite()) {
            return Err(Error::INVALID_ARGUMENT);
        }
        Ok(values
            .chunks_exact(3)
            .map(|rgb| [rgb[0], rgb[1], rgb[2], 1.])
            .collect())
    }
}

#[test]
fn profiles_round_trip_and_compatible_icc_contexts_reuse_the_rgb_cube() {
    let (_, device, _) = super::tests::setup();
    assert!(
        device
            .create_color_context(ColorSpace::Custom, &[0; 256])
            .is_err()
    );
    let bytes = ColorProfile::new_srgb().encode().unwrap();
    let custom = || {
        device
            .create_color_context(ColorSpace::Custom, &bytes)
            .unwrap()
    };
    let mut key = Conversion {
        source: Some(custom()),
        destination: Some(device.create_color_context(ColorSpace::ScRgb, &[]).unwrap()),
        intents: [1, 1],
        quality: 0,
    };
    let cache = ColorCache::default();
    let lut = cache.lookup(&key).unwrap();
    assert!((lut[8][0] - 0.21404).abs() < 0.001);
    assert_eq!(key.source.as_ref().unwrap().profile(), bytes);
    key.source = Some(custom());
    assert!(Rc::ptr_eq(&lut, &cache.lookup(&key).unwrap()));
    key.intents = [0, 1];
    assert!(!Rc::ptr_eq(&lut, &cache.lookup(&key).unwrap()));
}
