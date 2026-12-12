// Windows interface identities and vtable lengths, in native byte order.
macro_rules! interfaces {
    ($( $name:ident = ($iid:literal, $slots:literal) ),+ $(,)?) => {
        #[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
        pub enum Interface {
            Unknown,
            $( $name, )+
        }
        impl Interface {
            pub fn iid(self) -> [u8; 16] {
                let value: u128 = match self {
                    Self::Unknown => 0x0000000000000000c000000000000046,
                    $( Self::$name => $iid, )+
                };
                let mut bytes = value.to_be_bytes();
                bytes[..4].reverse();
                bytes[4..6].reverse();
                bytes[6..8].reverse();
                bytes
            }
            pub fn slots(self) -> u32 {
                match self {
                    Self::Unknown => 3,
                    $( Self::$name => $slots, )+
                }
            }
        }
    };
}
interfaces! {
    Factory8 = (0x1dd9e8da1c774d40b0cf98fefdff9512, 16),
    Volume8 = (0xbd7349f514f142e49c79972380db40c0, 11),
    SwapChain8 = (0x928c088b76b94c6ba536a590853876cd, 5),
    Surface8 = (0xb96eebcab3264ea5882f2ff5bae021dd, 11),
    Resource8 = (0x1b36bb7b09b7410ab4457d1430d7b33f, 11),
    VertexBuffer8 = (0x8aeeeac705f944d4b591000b0df1cb95, 14),
    IndexBuffer8 = (0x0e689c9a053d44a09d92db0e3d750f86, 14),
    BaseTexture8 = (0xb4211cfa51b94a9fab78db99b2bb678e, 14),
    CubeTexture8 = (0x3ee5b9682aca4c348bb57e0c3d19b750, 19),
    Texture8 = (0xe4cdd57528664f01b12e7eece1ec9358, 19),
    VolumeTexture8 = (0x4b8aaafa140f42ba9131597eafaa2ead, 19),
    Device8 = (0x7385e5df8fe841d586b6d7b48547b6cf, 97),
    Factory9 = (0x81bdcbca64d4426dae8dad0147f4275c, 17),
    Volume9 = (0x24f416e61f674aa7b88ed33f6f3128a1, 11),
    SwapChain9 = (0x794950f2adfc458a905e10a10b0b503b, 10),
    Resource9 = (0x05eec05d8f7d4362b999d1baf357c704, 11),
    Surface9 = (0x0cfbaf3a9ff6429a99b3a2796af8b89b, 17),
    VertexBuffer9 = (0xb64bb1b5fd704df6bf9119d0a12455e3, 14),
    IndexBuffer9 = (0x7c9dd65ed3f74529acee785830acde35, 14),
    BaseTexture9 = (0x580ca87e1d3c4d54991db7d3e3c298ce, 17),
    CubeTexture9 = (0xfff32f81d953473a922393d652aba93f, 22),
    Texture9 = (0x85c312273de54f009b3af11ac38c18b5, 22),
    VolumeTexture9 = (0x2518526ce7894111a7b947ef328d13e6, 22),
    VertexDeclaration9 = (0xdd13c59c36fa4098a8fbc7ed39dc8546, 5),
    VertexShader9 = (0xefc5557e626546138a9443857889eb36, 5),
    PixelShader9 = (0x6d3bdbdc5b024415b852ce5e8bccb289, 5),
    StateBlock9 = (0xb07c4fe5310d4ba8a23c4f0f206f218b, 6),
    Query9 = (0xd9771460a6954f26bbd327b840b541cc, 8),
    Device9On12 = (0xe7fda234b5894049940d8878977531c8, 6),
    Device9 = (0xd0223b96bf7a43fd92bda43b0d82b9eb, 119),
    Factory9Ex = (0x0217724169fc400c8ff193a44df6861d, 22),
    SwapChain9Ex = (0x91886caf1c3d4d2ea0ab3e4c7d8d3303, 13),
    Device9Ex = (0xb18b10ce2649405a870f95f777d4313a, 134),
}

impl Interface {
    fn base(self) -> Option<Self> {
        use Interface::*;
        Some(match self {
            Unknown => return None,
            Factory9Ex => Factory9,
            Device9Ex => Device9,
            SwapChain9Ex => SwapChain9,
            Texture8 | CubeTexture8 | VolumeTexture8 => BaseTexture8,
            Texture9 | CubeTexture9 | VolumeTexture9 => BaseTexture9,
            BaseTexture8 | VertexBuffer8 | IndexBuffer8 => Resource8,
            BaseTexture9 | VertexBuffer9 | IndexBuffer9 | Surface9 => Resource9,
            _ => Unknown,
        })
    }
    pub fn recognizes(self, iid: &[u8; 16]) -> bool {
        std::iter::successors(Some(self), |kind| kind.base()).any(|kind| kind.iid() == *iid)
    }
}
