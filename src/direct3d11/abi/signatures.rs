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
            Self::Object12 => {
                const {
                    &[
                        h(4), // 3 GetPrivateData
                        h(4), // 4 SetPrivateData
                        h(3), // 5 SetPrivateDataInterface
                        h(2), // 6 SetName
                    ]
                }
            }
            Self::DeviceChild12 => {
                const {
                    &[
                        h(3), // 7 GetDevice
                    ]
                }
            }
            Self::Pageable12 => &[],
            Self::Device12 => {
                const {
                    &[
                        u(1),                                   // 7 GetNodeCount
                        h(4),                                   // 8 CreateCommandQueue
                        h(4),                                   // 9 CreateCommandAllocator
                        h(4),                                   // 10 CreateGraphicsPipelineState
                        h(4),                                   // 11 CreateComputePipelineState
                        h(7),                                   // 12 CreateCommandList
                        h(4),                                   // 13 CheckFeatureSupport
                        h(4),                                   // 14 CreateDescriptorHeap
                        u(2), // 15 GetDescriptorHandleIncrementSize
                        h(6), // 16 CreateRootSignature
                        v(3), // 17 CreateConstantBufferView
                        v(4), // 18 CreateShaderResourceView
                        v(5), // 19 CreateUnorderedAccessView
                        v(4), // 20 CreateRenderTargetView
                        v(4), // 21 CreateDepthStencilView
                        v(3), // 22 CreateSampler
                        v(8), // 23 CopyDescriptors
                        v(5), // 24 CopyDescriptorsSimple
                        Signature::new(5, ReturnKind::Pointer), // 25 GetResourceAllocationInfo
                        Signature::new(4, ReturnKind::Pointer), // 26 GetCustomHeapProperties
                        h(8), // 27 CreateCommittedResource
                        h(4), // 28 CreateHeap
                        h(8).with_wide_argument(2), // 29 CreatePlacedResource
                        h(6), // 30 CreateReservedResource
                        h(6), // 31 CreateSharedHandle
                        h(4), // 32 OpenSharedHandle
                        h(4), // 33 OpenSharedHandleByName
                        h(3), // 34 MakeResident
                        h(3), // 35 Evict
                        h(5).with_wide_argument(1), // 36 CreateFence
                        h(1), // 37 GetDeviceRemovedReason
                        v(9).with_wide_argument(4), // 38 GetCopyableFootprints
                        h(4), // 39 CreateQueryHeap
                        h(2), // 40 SetStablePowerState
                        h(5), // 41 CreateCommandSignature
                        v(8), // 42 GetResourceTiling
                        Signature::new(2, ReturnKind::Pointer), // 43 GetAdapterLuid
                    ]
                }
            }
            Self::Device12_1 => {
                const {
                    &[
                        h(5), // 44 CreatePipelineLibrary
                        h(6), // 45 SetEventOnMultipleFenceCompletion
                        h(4), // 46 SetResidencyPriority
                    ]
                }
            }
            Self::CommandQueue12 => {
                const {
                    &[
                        v(11),                                  // 8 UpdateTileMappings
                        v(7),                                   // 9 CopyTileMappings
                        v(3),                                   // 10 ExecuteCommandLists
                        v(4),                                   // 11 SetMarker
                        v(4),                                   // 12 BeginEvent
                        v(1),                                   // 13 EndEvent
                        h(3).with_wide_argument(2),             // 14 Signal
                        h(3).with_wide_argument(2),             // 15 Wait
                        h(2),                                   // 16 GetTimestampFrequency
                        h(3),                                   // 17 GetClockCalibration
                        Signature::new(2, ReturnKind::Pointer), // 18 GetDesc
                    ]
                }
            }
            Self::Fence12 => {
                const {
                    &[
                        Signature::new(1, ReturnKind::Unsigned64), // 8 GetCompletedValue
                        h(3).with_wide_argument(1),                // 9 SetEventOnCompletion
                        h(2).with_wide_argument(1),                // 10 Signal
                    ]
                }
            }
            Self::Fence12_1 => {
                const {
                    &[
                        u(1), // 11 GetCreationFlags
                    ]
                }
            }
            Self::Resource12 => {
                const {
                    &[
                        h(4),                                      // 8 Map
                        v(3),                                      // 9 Unmap
                        Signature::new(2, ReturnKind::Pointer),    // 10 GetDesc
                        Signature::new(1, ReturnKind::Unsigned64), // 11 GetGPUVirtualAddress
                        h(6),                                      // 12 WriteToSubresource
                        h(6),                                      // 13 ReadFromSubresource
                        h(3),                                      // 14 GetHeapProperties
                    ]
                }
            }
            Self::CommandAllocator12 => {
                const {
                    &[
                        h(1), // 8 Reset
                    ]
                }
            }
            Self::CommandList12 => {
                const {
                    &[
                        u(1), // 8 GetType
                    ]
                }
            }
            Self::GraphicsCommandList12 => {
                const {
                    &[
                        h(1), // 9 Close
                        h(3), // 10 Reset
                        v(2), // 11 ClearState
                        v(5), // 12 DrawInstanced
                        v(6), // 13 DrawIndexedInstanced
                        v(4), // 14 Dispatch
                        v(6).with_wide_argument(2)
                            .with_wide_argument(4)
                            .with_wide_argument(5), // 15 CopyBufferRegion
                        v(7), // 16 CopyTextureRegion
                        v(3), // 17 CopyResource
                        v(7).with_wide_argument(5), // 18 CopyTiles
                        v(6), // 19 ResolveSubresource
                        v(2), // 20 IASetPrimitiveTopology
                        v(3), // 21 RSSetViewports
                        v(3), // 22 RSSetScissorRects
                        v(2), // 23 OMSetBlendFactor
                        v(2), // 24 OMSetStencilRef
                        v(2), // 25 SetPipelineState
                        v(3), // 26 ResourceBarrier
                        v(2), // 27 ExecuteBundle
                        v(3), // 28 SetDescriptorHeaps
                        v(2), // 29 SetComputeRootSignature
                        v(2), // 30 SetGraphicsRootSignature
                        v(3).with_wide_argument(2), // 31 SetComputeRootDescriptorTable
                        v(3).with_wide_argument(2), // 32 SetGraphicsRootDescriptorTable
                        v(4), // 33 SetComputeRoot32BitConstant
                        v(4), // 34 SetGraphicsRoot32BitConstant
                        v(5), // 35 SetComputeRoot32BitConstants
                        v(5), // 36 SetGraphicsRoot32BitConstants
                        v(3).with_wide_argument(2), // 37 SetComputeRootConstantBufferView
                        v(3).with_wide_argument(2), // 38 SetGraphicsRootConstantBufferView
                        v(3).with_wide_argument(2), // 39 SetComputeRootShaderResourceView
                        v(3).with_wide_argument(2), // 40 SetGraphicsRootShaderResourceView
                        v(3).with_wide_argument(2), // 41 SetComputeRootUnorderedAccessView
                        v(3).with_wide_argument(2), // 42 SetGraphicsRootUnorderedAccessView
                        v(2), // 43 IASetIndexBuffer
                        v(4), // 44 IASetVertexBuffers
                        v(4), // 45 SOSetTargets
                        v(5), // 46 OMSetRenderTargets
                        with_float(v(7), 3), // 47 ClearDepthStencilView
                        v(5), // 48 ClearRenderTargetView
                        v(7).with_wide_argument(1), // 49 ClearUnorderedAccessViewUint
                        v(7).with_wide_argument(1), // 50 ClearUnorderedAccessViewFloat
                        v(3), // 51 DiscardResource
                        v(4), // 52 BeginQuery
                        v(4), // 53 EndQuery
                        v(7).with_wide_argument(6), // 54 ResolveQueryData
                        v(4).with_wide_argument(2), // 55 SetPredication
                        v(4), // 56 SetMarker
                        v(4), // 57 BeginEvent
                        v(1), // 58 EndEvent
                        v(7).with_wide_argument(4).with_wide_argument(6), // 59 ExecuteIndirect
                    ]
                }
            }
            Self::CommandSignature12 => &[],
            Self::DescriptorHeap12 => {
                const {
                    &[
                        Signature::new(2, ReturnKind::Pointer), // 8 GetDesc
                        Signature::new(2, ReturnKind::Pointer), // 9 GetCPUDescriptorHandleForHeapStart
                        Signature::new(2, ReturnKind::Pointer), // 10 GetGPUDescriptorHandleForHeapStart
                    ]
                }
            }
            Self::Heap12 => {
                const {
                    &[
                        Signature::new(2, ReturnKind::Pointer), // 8 GetDesc
                    ]
                }
            }
            Self::PipelineState12 => {
                const {
                    &[
                        h(2), // 8 GetCachedBlob
                    ]
                }
            }
            Self::RootSignature12 => &[],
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
            Self::On12 => const { &[h(7), v(3), v(3)] },
            Self::On12_1 => const { &[h(3)] },
            Self::On12_2 => const { &[h(5), h(5)] },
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
