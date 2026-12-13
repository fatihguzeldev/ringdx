use super::*;

// CLSIDs are stored in Windows GUID byte order (WinSDK d2d1effects*.h).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    ColorManagement,
    LookupTable3D,
    ColorMatrix,
    DiscreteTransfer,
    GammaTransfer,
    LinearTransfer,
    TableTransfer,
    Opacity,
    Premultiply,
    Saturation,
    UnPremultiply,
    ArithmeticComposite,
    Blend,
    Composite,
    Affine,
    Border,
    Crop,
    Scale,
    Tile,
    ConvolveMatrix,
    GaussianBlur,
    Shadow,
}
impl Kind {
    pub const REGISTERED: &[(Self, u128)] = &[
        (Self::ColorManagement, 0x4c52281ad6fda44aae8f837eb8267b37),
        (Self::LookupTable3D, 0xda0e9e348800794a9ca3c7e300202020),
        (Self::ColorMatrix, 0xd6031f921c64df47852db4bb6153ae11),
        (Self::DiscreteTransfer, 0xcd6f86908e484b45af06e5041b66c36c),
        (Self::GammaTransfer, 0xc444944019c4a041b0c18cd0c0a18e42),
        (Self::LinearTransfer, 0xfdc847adef63cc4a9b5167979c036c06),
        (Self::TableTransfer, 0xc318f85b435ecb48b631868396d6a1d4),
        (Self::Opacity, 0xa4791d8128de54448094c64685f8bd4c),
        (Self::Premultiply, 0x19b4ea06edde184080d23e1d471adeb2),
        (Self::Saturation, 0xcfd9b25c7d329f45a0ce40c0b2086bf7),
        (Self::UnPremultiply, 0x89c49afb8daded419999bb6347d110f7),
        (
            Self::ArithmeticComposite,
            0x371415fc9a048447a24af1c4daf20987,
        ),
        (Self::Blend, 0x7bb7c581f813dd4cad20c890547ac65d),
        (Self::Composite, 0x519ffc48acf6f1488b583b28ac46f76d),
        (Self::Affine, 0x8574a96a5463fc4c908ce4a74f62c96c),
        (Self::Border, 0xc0492d2acf4ac7438c6a7c4a27874d27),
        (Self::Crop, 0x10713fe29a0e2443af476a2c0c46f35b),
        (Self::Scale, 0x6993af9d46380e4da44e0c607934a5d7),
        (Self::Tile, 0x384178b0763bc54bb13b0fa2ad02659f),
        (Self::ConvolveMatrix, 0x088c7f4033553143a34123cc3877843e),
        (Self::GaussianBlur, 0x696deb1fe62fc94a8c581d7f93e7a6a5),
        (Self::Shadow, 0x61a37ec66318694e89db695d3e9a5b6b),
    ];
    pub fn clsid(self) -> [u8; 16] {
        Self::REGISTERED
            .iter()
            .find(|(kind, _)| *kind == self)
            .unwrap()
            .1
            .to_be_bytes()
    }
    pub fn from_clsid(id: [u8; 16]) -> Result<Self> {
        let id = u128::from_be_bytes(id);
        if let Some((kind, _)) = Self::REGISTERED.iter().find(|(_, key)| *key == id) {
            return Ok(*kind);
        }
        const OUTSIDE_REGISTRY: &[u128] = &[
            0x0b4d84c2863de74685ba526c9240f3fb, // 3DPerspectiveTransform
            0x047b46e861ec8a4bb5ded4d73debea5a, // 3DTransform
            0xf0cf0ec8d53f054f8328c5d1724b4f0a, // AlphaMask
            0xe42b3e91cffde24fa5f02454f14ff408, // Atlas
            0x4dc2b65fddc63142940450f4d5c3252d, // BitmapSource
            0x1e8dea8cb0778649b3b92f0c0eae7887, // Brightness
            0x5b1fc0740d2a8c4088e2c7a3c7197742, // ChromaKey
            0x8aa748b6d50e804fa94a8e825aca6b77, // Contrast
            0xe875f512b14d5f489a8403a07dd3829f, // CrossFade
            0xa6194317e958b249bb63caf2c811a3db, // DirectionalBlur
            0x6483c4ed17041141945043845fa9f890, // DisplacementMap
            0x62fd7e3e2da3d446a83c5278889ac954, // DistantDiffuse
            0xe51e8c42b87750448ab572219c21abda, // DistantSpecular
            0xc7c5266ce034fc469cfde5823706e228, // DpiCompensation
            0xca83f5ef07cba94aac5d2cc44c76460f, // EdgeDetection
            0x2bebc5b14803f04381074957cacba2ae, // Emboss
            0xfa8c6cb534f6ee41bee0ffa617106004, // Exposure
            0x203cc26169ae8e4d94cf50078df638f2, // Flood
            0xebe0dd362537e042836d52fb20aee644, // Grayscale
            0x8d740b7b10468644a90c999d9a2e2b11, // HdrToneMap
            0x8483dcca3f327e4ca3612e2b24df6ee4, // HighlightsShadows
            0xd0b71d88eef74d4da6d24697acc66ee8, // Histogram
            0xec58440f324b1b499e85bd73f44d3eb6, // HueRotation
            0xbda6787b4101ef4d8a526356ee0cbdd5, // HueToRgb
            0x4d78c3e039cb844eb6fd6b72f0810263, // Invert
            0xb71a2541eb0bf8469da759e93fcce5de, // LuminanceToAlpha
            0x0dc4e6ea6a622d4cbfcb391001abe202, // Morphology
            0x6a00536c50449941aa5bad1656fece5e, // OpacityMetadata
            0xc303e3b98cc0914f8b7b38656bc48c20, // PointDiffuse
            0x26cac309e23a094f9ebced3865d53f22, // PointSpecular
            0x5e948821a3336643b7bc086bd02d0884, // Posterize
            0xece5f323e8913d4dad0aafadc1004aa1, // RgbToHue
            0x10f41a3a1d5fbe4d84df915da79b7153, // Sepia
            0xcb87b8c9ffc5c54d9779273dcf417c7d, // Sharpen
            0x05118a813279f444aa8608ae7b2f2c93, // SpotDiffuse
            0x1e42aeed5476374a9db871acc1beb3c1, // SpotSpecular
            0x127ba44da379b04f8237bbc3b2a4de08, // Straighten
            0x87601789f98a084aaeb1895f38db1766, // TemperatureTint
            0x172b3136ddf71440915dffca768cf211, // Tint
            0xaeb62bcf9a88d74aba29a2fd732c9fc9, // Turbulence
            0xbe400cc0675ea34c95b4f4b02c115135, // Vignette
            0xdbcaa144dd6c18488ff426c1cfe95bdb, // WhiteLevelAdjustment
            0xc13c5099c766c945a8758ad8a7914401, // YCbCr
        ];
        Err(if OUTSIDE_REGISTRY.contains(&id) {
            Error::UNSUPPORTED
        } else {
            Error::EFFECT_IS_NOT_REGISTERED
        })
    }
}
