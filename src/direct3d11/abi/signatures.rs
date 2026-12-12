use super::{
    Interface,
    frame::{ReturnKind, Signature},
};

const fn h(args: u8) -> Signature {
    Signature::new(args, ReturnKind::HResult)
}
const fn u(args: u8) -> Signature {
    Signature::new(args, ReturnKind::Unsigned)
}
const fn v(args: u8) -> Signature {
    Signature::new(args, ReturnKind::Void)
}
const fn f(args: u8) -> Signature {
    Signature::new(args, ReturnKind::Float)
}

const fn with_float(mut signature: Signature, position: u8) -> Signature {
    signature.float_arguments = 1 << position;
    signature
}

impl Interface {
    pub(super) fn signature(self, slot: u32) -> Option<Signature> {
        if matches!(self, Self::D3d10Device | Self::D3d10Device1) && slot >= 3 {
            return (slot < self.slots())
                .then(|| super::d3d10::device_signature(slot))
                .flatten();
        }
        if let Some(base) = self.base() {
            if slot < base.slots() {
                return base.signature(slot);
            }
            return self
                .own_signatures()
                .get((slot - base.slots()) as usize)
                .copied();
        }
        self.own_signatures().get(slot as usize).copied()
    }

    // Argument counts include the COM receiver and follow the SDK vtable order.
    fn own_signatures(self) -> &'static [Signature] {
        match self {
            Self::DxCoreFactory => const { &[h(5), h(4), u(2), h(6), h(2)] },
            Self::DxCoreFactory1 => const { &[h(6)] },
            Self::DxCoreList => const { &[h(4), u(1), u(1), h(3), h(3), u(2)] },
            Self::DxCoreAdapter => {
                const { &[u(1), u(2), u(2), h(4), h(3), u(2), h(6), u(2), h(6), h(3)] }
            }
            Self::DxCoreAdapter1 => const { &[h(6)] },
            Self::Unknown => const { &[h(3), u(1), u(1)] },
            Self::DeviceChild => const { &[v(2), h(4), h(4), h(3)] },
            Self::DepthStencilState => const { &[v(2)] },
            Self::BlendState => const { &[v(2)] },
            Self::BlendState1 => const { &[v(2)] },
            Self::RasterizerState => const { &[v(2)] },
            Self::RasterizerState1 => const { &[v(2)] },
            Self::RasterizerState2 => const { &[v(2)] },
            Self::Resource => const { &[v(2), v(2), u(1)] },
            Self::Buffer => const { &[v(2)] },
            Self::Texture1D => const { &[v(2)] },
            Self::Texture2D => const { &[v(2)] },
            Self::Texture3D => const { &[v(2)] },
            Self::Texture2D1 | Self::Texture3D1 => const { &[v(2)] },
            Self::View => const { &[v(2)] },
            Self::ShaderResourceView => const { &[v(2)] },
            Self::RenderTargetView => const { &[v(2)] },
            Self::DepthStencilView => const { &[v(2)] },
            Self::UnorderedAccessView => const { &[v(2)] },
            Self::ShaderResourceView1 | Self::RenderTargetView1 | Self::UnorderedAccessView1 => {
                const { &[v(2)] }
            }
            Self::VertexShader => const { &[] },
            Self::HullShader => const { &[] },
            Self::DomainShader => const { &[] },
            Self::GeometryShader => const { &[] },
            Self::PixelShader => const { &[] },
            Self::ComputeShader => const { &[] },
            Self::InputLayout => const { &[] },
            Self::SamplerState => const { &[v(2)] },
            Self::Asynchronous => const { &[u(1)] },
            Self::Query | Self::Query1 => const { &[v(2)] },
            Self::Predicate => const { &[] },
            Self::Counter => const { &[v(2)] },
            Self::ClassInstance => const { &[v(2), v(2), v(3), v(3)] },
            Self::ClassLinkage => const { &[h(4), h(7)] },
            Self::CommandList => const { &[u(1)] },
            Self::DeviceContext => {
                const {
                    &[
                        v(4),
                        v(4),
                        v(4),
                        v(4),
                        v(4),
                        v(4),
                        v(3),
                        h(6),
                        v(3),
                        v(4),
                        v(2),
                        v(6),
                        v(4),
                        v(6),
                        v(5),
                        v(4),
                        v(4),
                        v(2),
                        v(4),
                        v(4),
                        v(2),
                        v(2),
                        h(5),
                        v(3),
                        v(4),
                        v(4),
                        v(4),
                        v(8),
                        v(4),
                        v(3),
                        v(4),
                        v(1),
                        v(3),
                        v(3),
                        v(4),
                        v(3),
                        v(2),
                        v(3),
                        v(3),
                        v(9),
                        v(3),
                        v(7),
                        v(4),
                        v(3),
                        v(3),
                        v(3),
                        with_float(v(5), 3),
                        v(2),
                        with_float(v(3), 2),
                        f(2),
                        v(6),
                        v(3),
                        v(4),
                        v(4),
                        v(4),
                        v(4),
                        v(4),
                        v(4),
                        v(4),
                        v(4),
                        v(4),
                        v(5),
                        v(4),
                        v(4),
                        v(4),
                        v(4),
                        v(4),
                        v(4),
                        v(4),
                        v(4),
                        v(4),
                        v(2),
                        v(6),
                        v(4),
                        v(4),
                        v(4),
                        v(2),
                        v(4),
                        v(4),
                        v(3),
                        v(4),
                        v(4),
                        v(4),
                        v(7),
                        v(4),
                        v(3),
                        v(3),
                        v(2),
                        v(3),
                        v(3),
                        v(4),
                        v(4),
                        v(4),
                        v(4),
                        v(4),
                        v(4),
                        v(4),
                        v(4),
                        v(4),
                        v(4),
                        v(4),
                        v(4),
                        v(4),
                        v(1),
                        v(1),
                        u(1),
                        u(1),
                        h(3),
                    ]
                }
            }
            Self::Device => {
                const {
                    &[
                        h(4),
                        h(4),
                        h(4),
                        h(4),
                        h(4),
                        h(4),
                        h(4),
                        h(4),
                        h(6),
                        h(5),
                        h(5),
                        h(10),
                        h(5),
                        h(5),
                        h(5),
                        h(5),
                        h(2),
                        h(3),
                        h(3),
                        h(3),
                        h(3),
                        h(3),
                        h(3),
                        h(3),
                        h(3),
                        h(4),
                        h(3),
                        h(4),
                        v(2),
                        h(10),
                        h(4),
                        h(4),
                        h(4),
                        h(3),
                        u(1),
                        u(1),
                        h(1),
                        v(2),
                        h(2),
                        u(1),
                    ]
                }
            }
            Self::DeviceContextState => const { &[] },
            Self::Device1 => const { &[v(2), h(3), h(3), h(3), h(8), h(4), h(5)] },
            Self::Device2 => const { &[v(2), h(3), v(8), h(5)] },
            Self::Fence => {
                const {
                    &[
                        h(5),
                        Signature::new(1, ReturnKind::Unsigned64),
                        h(3).with_wide_argument(1),
                    ]
                }
            }
            Self::Device5 => const { &[h(4), h(5).with_wide_argument(1)] },
            Self::DeviceContext4 => {
                const { &[h(3).with_wide_argument(2), h(3).with_wide_argument(2)] }
            }
            Self::Device4 => const { &[h(3), v(2)] },
            Self::Device3 => {
                const {
                    &[
                        h(4),
                        h(4),
                        h(3),
                        h(4),
                        h(4),
                        h(4),
                        h(3),
                        v(2),
                        h(3),
                        v(7),
                        v(7),
                    ]
                }
            }
            Self::DeviceContext3 => const { &[v(3), v(2), v(2)] },
            Self::DeviceContext2 => {
                const {
                    &[
                        h(11),
                        h(7),
                        v(7).with_wide_argument(5),
                        v(6),
                        h(3).with_wide_argument(2),
                        v(3),
                        u(1),
                        v(3),
                        v(3),
                        v(1),
                    ]
                }
            }
            Self::DeviceContext1 => {
                const {
                    &[
                        v(10),
                        v(8),
                        v(2),
                        v(2),
                        v(6),
                        v(6),
                        v(6),
                        v(6),
                        v(6),
                        v(6),
                        v(6),
                        v(6),
                        v(6),
                        v(6),
                        v(6),
                        v(6),
                        v(3),
                        v(5),
                        v(4),
                    ]
                }
            }
            Self::DxgiObject => const { &[h(4), h(3), h(4), h(3)] },
            Self::DxgiDeviceSubObject => const { &[h(3)] },
            Self::DxgiResource => const { &[h(2), h(2), h(2), h(2)] },
            Self::DxgiResource1 => const { &[h(3), h(5)] },
            Self::DxgiKeyedMutex => {
                const { &[h(3).with_wide_argument(1), h(2).with_wide_argument(1)] }
            }
            Self::DxgiSurface => const { &[h(2), h(3), h(1)] },
            Self::DxgiSurface1 => const { &[h(3), h(2)] },
            Self::DxgiSurface2 => const { &[h(4)] },
            Self::DxgiAdapter => const { &[h(3), h(2), h(3)] },
            Self::DxgiOutput => {
                const {
                    &[
                        h(2),
                        h(5),
                        h(4),
                        h(1),
                        h(3),
                        v(1),
                        h(2),
                        h(2),
                        h(2),
                        h(2),
                        h(2),
                        h(2),
                    ]
                }
            }
            Self::DxgiOutput1 => const { &[h(5), h(4), h(2), h(3)] },
            Self::DxgiOutputDuplication => {
                const { &[v(2), h(4), h(4), h(4), h(5), h(2), h(1), h(1)] }
            }
            Self::DxgiSwapChain => {
                const { &[h(3), h(4), h(3), h(3), h(2), h(6), h(2), h(2), h(2), h(2)] }
            }
            Self::DxgiFactory => const { &[h(3), h(3), h(2), h(4), h(3)] },
            Self::DxgiDevice => const { &[h(2), h(6), h(4), h(2), h(2)] },
            Self::DxgiFactory1 => const { &[h(3), u(1)] },
            Self::DxgiFactory2 => {
                const {
                    &[
                        u(1),
                        h(7),
                        h(6),
                        h(3),
                        h(4),
                        h(3),
                        v(2),
                        h(4),
                        h(3),
                        v(2),
                        h(5),
                    ]
                }
            }
            Self::DxgiDisplayControl => const { &[u(1), v(2)] },
            Self::D3d10Device | Self::D3d10Device1 => const { &[] },
            Self::D3d10DeviceChild => const { &[v(2), h(4), h(4), h(3)] },
            Self::D3d10Resource => const { &[v(2), v(2), u(1)] },
            Self::D3d10Buffer => const { &[h(4), v(1), v(2)] },
            Self::D3d10Texture1D | Self::D3d10Texture2D | Self::D3d10Texture3D => {
                const { &[h(5), v(2), v(2)] }
            }
            Self::D3d10Asynchronous => const { &[v(1), v(1), h(4), u(1)] },
            Self::D3d10DepthStencilState
            | Self::D3d10BlendState
            | Self::D3d10BlendState1
            | Self::D3d10RasterizerState
            | Self::D3d10View
            | Self::D3d10ShaderResourceView
            | Self::D3d10ShaderResourceView1
            | Self::D3d10RenderTargetView
            | Self::D3d10DepthStencilView
            | Self::D3d10SamplerState
            | Self::D3d10Query
            | Self::D3d10Counter => const { &[v(2)] },
            Self::D3d10VertexShader
            | Self::D3d10GeometryShader
            | Self::D3d10PixelShader
            | Self::D3d10InputLayout
            | Self::D3d10Predicate => const { &[] },
            Self::D3d10Multithread => const { &[v(1), v(1), u(2), u(1)] },
            Self::DxgiSwapChain1 => {
                const {
                    &[
                        h(2),
                        h(2),
                        h(2),
                        h(3),
                        h(4),
                        u(1),
                        h(2),
                        h(2),
                        h(2),
                        h(2),
                        h(2),
                    ]
                }
            }
            Self::DxgiAdapter1 => const { &[h(2)] },
            Self::DxgiAdapter2 => const { &[h(2)] },
            Self::DxgiDevice1 => const { &[h(2), h(2)] },
            Self::DxgiDevice2 => const { &[h(4), h(4), h(2)] },
            Self::DxgiFactory3 | Self::DxgiOutput2 => const { &[u(1)] },
            Self::DxgiDevice3 => const { &[v(1)] },
            Self::DxgiSwapChain2 => {
                const {
                    &[
                        h(3),
                        h(3),
                        h(2),
                        h(2),
                        Signature::new(1, ReturnKind::Pointer),
                        h(2),
                        h(2),
                    ]
                }
            }
            Self::DxgiOutput3 => const { &[h(4)] },
            Self::DxgiSwapChain3 => const { &[u(1), h(3), h(2), h(8)] },
            Self::DxgiOutput4 => const { &[h(5)] },
            Self::DxgiFactory4 => const { &[h(4).with_wide_argument(1), h(3)] },
            Self::DxgiAdapter3 => {
                const { &[h(3), v(2), h(4), h(4).with_wide_argument(3), h(3), v(2)] }
            }
            Self::DxgiOutput5 => const { &[h(6)] },
            Self::DxgiSwapChain4 => const { &[h(4)] },
            Self::DxgiDevice4 => const { &[h(5), h(4)] },
            Self::DxgiFactory5 => const { &[h(4)] },
            Self::DxgiAdapter4 => const { &[h(2)] },
            Self::DxgiOutput6 => const { &[h(2), h(2)] },
            Self::DxgiFactory6 => const { &[h(5)] },
            Self::DxgiFactory7 => const { &[h(3), h(2)] },
            Self::DxgiAdapter5 => const { &[h(2), h(2), h(2)] },
            Self::DxgiSwapChain5 => const { &[h(2), u(1), h(9)] },
            Self::DxgiFactory8 => const { &[h(7), h(6), h(5)] },
            Self::DxgiFactoryMedia2 => const { &[h(6)] },
            Self::DxgiFactoryMedia => const { &[h(6), h(7)] },
            Self::DxgiSwapChainMedia => const { &[h(2), h(2), h(4)] },
            Self::DxgiDecodeSwapChain => {
                const { &[h(4), h(2), h(2), h(3), h(2), h(2), h(3), h(2), u(1)] }
            }
        }
    }
}
