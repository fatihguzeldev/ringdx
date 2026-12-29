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
    signature.float_arguments |= 1 << position;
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
            Self::VideoProcessorEnumerator => {
                const {
                    &[
                        h(2), // 7 GetVideoProcessorContentDesc
                        h(3), // 8 CheckVideoProcessorFormat
                        h(2), // 9 GetVideoProcessorCaps
                        h(3), // 10 GetVideoProcessorRateConversionCaps
                        h(4), // 11 GetVideoProcessorCustomRate
                        h(3), // 12 GetVideoProcessorFilterRange
                    ]
                }
            }
            Self::VideoProcessor => {
                const {
                    &[
                        v(2), // 7 GetContentDesc
                        v(2), // 8 GetRateConversionCaps
                    ]
                }
            }
            Self::VideoProcessorInputView => {
                const {
                    &[
                        v(2), // 8 GetDesc
                    ]
                }
            }
            Self::VideoProcessorOutputView => {
                const {
                    &[
                        v(2), // 8 GetDesc
                    ]
                }
            }
            Self::VideoContext => {
                const {
                    &[
                        h(5),                               // 7 GetDecoderBuffer
                        h(3),                               // 8 ReleaseDecoderBuffer
                        h(5),                               // 9 DecoderBeginFrame
                        h(2),                               // 10 DecoderEndFrame
                        h(4),                               // 11 SubmitDecoderBuffers
                        h(3),                               // 12 DecoderExtension
                        v(4),                               // 13 VideoProcessorSetOutputTargetRect
                        v(4),                // 14 VideoProcessorSetOutputBackgroundColor
                        v(3),                // 15 VideoProcessorSetOutputColorSpace
                        v(4),                // 16 VideoProcessorSetOutputAlphaFillMode
                        v(4),                // 17 VideoProcessorSetOutputConstriction
                        v(3),                // 18 VideoProcessorSetOutputStereoMode
                        h(5),                // 19 VideoProcessorSetOutputExtension
                        v(4),                // 20 VideoProcessorGetOutputTargetRect
                        v(4),                // 21 VideoProcessorGetOutputBackgroundColor
                        v(3),                // 22 VideoProcessorGetOutputColorSpace
                        v(4),                // 23 VideoProcessorGetOutputAlphaFillMode
                        v(4),                // 24 VideoProcessorGetOutputConstriction
                        v(3),                // 25 VideoProcessorGetOutputStereoMode
                        h(5),                // 26 VideoProcessorGetOutputExtension
                        v(4),                // 27 VideoProcessorSetStreamFrameFormat
                        v(4),                // 28 VideoProcessorSetStreamColorSpace
                        v(6),                // 29 VideoProcessorSetStreamOutputRate
                        v(5),                // 30 VideoProcessorSetStreamSourceRect
                        v(5),                // 31 VideoProcessorSetStreamDestRect
                        with_float(v(5), 4), // 32 VideoProcessorSetStreamAlpha
                        v(5),                // 33 VideoProcessorSetStreamPalette
                        v(6),                // 34 VideoProcessorSetStreamPixelAspectRatio
                        with_float(with_float(v(6), 4), 5), // 35 VideoProcessorSetStreamLumaKey
                        v(9),                // 36 VideoProcessorSetStreamStereoFormat
                        v(4),                // 37 VideoProcessorSetStreamAutoProcessingMode
                        v(6),                // 38 VideoProcessorSetStreamFilter
                        h(6),                // 39 VideoProcessorSetStreamExtension
                        v(4),                // 40 VideoProcessorGetStreamFrameFormat
                        v(4),                // 41 VideoProcessorGetStreamColorSpace
                        v(6),                // 42 VideoProcessorGetStreamOutputRate
                        v(5),                // 43 VideoProcessorGetStreamSourceRect
                        v(5),                // 44 VideoProcessorGetStreamDestRect
                        v(5),                // 45 VideoProcessorGetStreamAlpha
                        v(5),                // 46 VideoProcessorGetStreamPalette
                        v(6),                // 47 VideoProcessorGetStreamPixelAspectRatio
                        v(6),                // 48 VideoProcessorGetStreamLumaKey
                        v(9),                // 49 VideoProcessorGetStreamStereoFormat
                        v(4),                // 50 VideoProcessorGetStreamAutoProcessingMode
                        v(6),                // 51 VideoProcessorGetStreamFilter
                        h(6),                // 52 VideoProcessorGetStreamExtension
                        h(6),                // 53 VideoProcessorBlt
                        h(4),                // 54 NegotiateCryptoSessionKeyExchange
                        v(6),                // 55 EncryptionBlt
                        v(9),                // 56 DecryptionBlt
                        v(4),                // 57 StartSessionKeyRefresh
                        v(2),                // 58 FinishSessionKeyRefresh
                        h(4),                // 59 GetEncryptionBltKey
                        h(4),                // 60 NegotiateAuthenticatedChannelKeyExchange
                        h(6),                // 61 QueryAuthenticatedChannel
                        h(5),                // 62 ConfigureAuthenticatedChannel
                        v(5),                // 63 VideoProcessorSetStreamRotation
                        v(5),                // 64 VideoProcessorGetStreamRotation
                    ]
                }
            }
            Self::VideoDevice => {
                const {
                    &[
                        h(4), // 3 CreateVideoDecoder
                        h(4), // 4 CreateVideoProcessor
                        h(3), // 5 CreateAuthenticatedChannel
                        h(5), // 6 CreateCryptoSession
                        h(4), // 7 CreateVideoDecoderOutputView
                        h(5), // 8 CreateVideoProcessorInputView
                        h(5), // 9 CreateVideoProcessorOutputView
                        h(3), // 10 CreateVideoProcessorEnumerator
                        u(1), // 11 GetVideoDecoderProfileCount
                        h(3), // 12 GetVideoDecoderProfile
                        h(4), // 13 CheckVideoDecoderFormat
                        h(3), // 14 GetVideoDecoderConfigCount
                        h(4), // 15 GetVideoDecoderConfig
                        h(4), // 16 GetContentProtectionCaps
                        h(5), // 17 CheckCryptoKeyExchange
                        h(4), // 18 SetPrivateData
                        h(3), // 19 SetPrivateDataInterface
                    ]
                }
            }
            Self::VideoContext1 => {
                const {
                    &[
                        h(4), // 65 SubmitDecoderBuffers1
                        h(5), // 66 GetDataForNewHardwareKey
                        h(3), // 67 CheckCryptoSessionStatus
                        h(5), // 68 DecoderEnableDownsampling
                        h(3), // 69 DecoderUpdateDownsampling
                        v(3), // 70 VideoProcessorSetOutputColorSpace1
                        v(3), // 71 VideoProcessorSetOutputShaderUsage
                        v(3), // 72 VideoProcessorGetOutputColorSpace1
                        v(3), // 73 VideoProcessorGetOutputShaderUsage
                        v(4), // 74 VideoProcessorSetStreamColorSpace1
                        v(6), // 75 VideoProcessorSetStreamMirror
                        v(4), // 76 VideoProcessorGetStreamColorSpace1
                        v(6), // 77 VideoProcessorGetStreamMirror
                        h(8), // 78 VideoProcessorGetBehaviorHints
                    ]
                }
            }
            Self::VideoDevice1 => {
                const {
                    &[
                        h(6), // 20 GetCryptoSessionPrivateDataSize
                        h(8), // 21 GetVideoDecoderCaps
                        h(8), // 22 CheckVideoDecoderDownsampling
                        h(6), // 23 RecommendVideoDecoderDownsampleParameters
                    ]
                }
            }
            Self::VideoProcessorEnumerator1 => {
                const {
                    &[
                        h(6), // 13 CheckVideoProcessorFormatConversion
                    ]
                }
            }
            Self::VideoContext2 => {
                const {
                    &[
                        v(5), // 79 VideoProcessorSetOutputHDRMetaData
                        v(5), // 80 VideoProcessorGetOutputHDRMetaData
                        v(6), // 81 VideoProcessorSetStreamHDRMetaData
                        v(6), // 82 VideoProcessorGetStreamHDRMetaData
                    ]
                }
            }
            Self::VideoDevice2 => {
                const {
                    &[
                        h(4), // 24 CheckFeatureSupport
                        h(5), // 25 NegotiateCryptoSessionKeyExchangeMT
                    ]
                }
            }
            Self::VideoContext3 => {
                const {
                    &[
                        h(8), // 83 DecoderBeginFrame1
                        h(4), // 84 SubmitDecoderBuffers2
                    ]
                }
            }
            Self::VideoDevice12 => {
                const {
                    &[
                        h(4), // 3 CheckFeatureSupport
                        h(4), // 4 CreateVideoDecoder
                        h(4), // 5 CreateVideoDecoderHeap
                        h(7), // 6 CreateVideoProcessor
                    ]
                }
            }
            Self::VideoProcessor12 => {
                const {
                    &[
                        u(1),                                   // 8 GetNodeMask
                        u(1),                                   // 9 GetNumInputStreamDescs
                        h(3),                                   // 10 GetInputStreamDescs
                        Signature::new(2, ReturnKind::Pointer), // 11 GetOutputStreamDesc
                    ]
                }
            }
            Self::VideoProcessCommandList12 => {
                const {
                    &[
                        h(1),                       // 9 Close
                        h(2),                       // 10 Reset
                        v(1),                       // 11 ClearState
                        v(3),                       // 12 ResourceBarrier
                        v(3),                       // 13 DiscardResource
                        v(4),                       // 14 BeginQuery
                        v(4),                       // 15 EndQuery
                        v(7).with_wide_argument(6), // 16 ResolveQueryData
                        v(4).with_wide_argument(2), // 17 SetPredication
                        v(4),                       // 18 SetMarker
                        v(4),                       // 19 BeginEvent
                        v(1),                       // 20 EndEvent
                        v(5),                       // 21 ProcessFrames
                        v(4),                       // 22 WriteBufferImmediate
                    ]
                }
            }
            Self::D2dResource => const { &[v(2)] },
            Self::D2dMultithread => const { &[u(1), v(1), v(1)] },
            Self::D2dFactory => {
                const {
                    &[
                        h(1), // 3 ReloadSystemMetrics
                        v(3), // 4 GetDesktopDpi
                        h(3), // 5 CreateRectangleGeometry
                        h(3), // 6 CreateRoundedRectangleGeometry
                        h(3), // 7 CreateEllipseGeometry
                        h(5), // 8 CreateGeometryGroup
                        h(4), // 9 CreateTransformedGeometry
                        h(2), // 10 CreatePathGeometry
                        h(5), // 11 CreateStrokeStyle
                        h(4), // 12 CreateDrawingStateBlock
                        h(4), // 13 CreateWicBitmapRenderTarget
                        h(4), // 14 CreateHwndRenderTarget
                        h(4), // 15 CreateDxgiSurfaceRenderTarget
                        h(3), // 16 CreateDCRenderTarget
                    ]
                }
            }
            Self::D2dFactory1 => {
                const {
                    &[
                        h(3), // 17 CreateDevice
                        h(5), // 18 CreateStrokeStyle
                        h(2), // 19 CreatePathGeometry
                        h(4), // 20 CreateDrawingStateBlock
                        h(3), // 21 CreateGdiMetafile
                        h(6), // 22 RegisterEffectFromStream
                        h(6), // 23 RegisterEffectFromString
                        h(2), // 24 UnregisterEffect
                        h(5), // 25 GetRegisteredEffects
                        h(3), // 26 GetEffectProperties
                    ]
                }
            }
            Self::D2dDrawingStateBlock => const { &[v(2); 4] },
            Self::D2dDrawingStateBlock1 => const { &[v(2); 2] },
            Self::D2dLayer => const { &[Signature::new(2, ReturnKind::Pointer)] },
            Self::D2dPrintControl => const { &[h(6).with_wide_argument(2), h(1)] },
            Self::D2dCommandList => const { &[h(2), h(1)] },
            Self::D2dImage => const { &[] },
            Self::D2dBitmap => {
                const {
                    &[
                        Signature::new(2, ReturnKind::Pointer), // 4 GetSize
                        Signature::new(2, ReturnKind::Pointer), // 5 GetPixelSize
                        Signature::new(2, ReturnKind::Pointer), // 6 GetPixelFormat
                        v(3),                                   // 7 GetDpi
                        h(4),                                   // 8 CopyFromBitmap
                        h(4),                                   // 9 CopyFromRenderTarget
                        h(4),                                   // 10 CopyFromMemory
                    ]
                }
            }
            Self::D2dBitmap1 => const { &[v(2), u(1), h(2), h(3), h(1)] },
            Self::D2dBrush => const { &[with_float(v(2), 1), v(2), f(1), v(2)] },
            Self::D2dBitmapBrush => const { &[v(2), v(2), v(2), v(2), u(1), u(1), u(1), v(2)] },
            Self::D2dBitmapBrush1 => const { &[v(2), u(1)] },
            Self::D2dImageBrush => {
                const { &[v(2), v(2), v(2), v(2), v(2), v(2), u(1), u(1), u(1), v(2)] }
            }
            Self::D2dSolidColorBrush => const { &[v(2), Signature::new(2, ReturnKind::Pointer)] },
            Self::D2dGradientStopCollection1 => const { &[v(3), u(1), u(1), u(1), u(1)] },
            Self::D2dGradientStopCollection => const { &[u(1), v(3), u(1), u(1)] },
            Self::D2dLinearGradientBrush => {
                const {
                    &[
                        v(2).with_wide_argument(1),
                        v(2).with_wide_argument(1),
                        Signature::new(2, ReturnKind::Pointer),
                        Signature::new(2, ReturnKind::Pointer),
                        v(2),
                    ]
                }
            }
            Self::D2dRadialGradientBrush => {
                const {
                    &[
                        v(2).with_wide_argument(1),
                        v(2).with_wide_argument(1),
                        with_float(v(2), 1),
                        with_float(v(2), 1),
                        Signature::new(2, ReturnKind::Pointer),
                        Signature::new(2, ReturnKind::Pointer),
                        f(1),
                        f(1),
                        v(2),
                    ]
                }
            }
            Self::D2dStrokeStyle => {
                const { &[u(1), u(1), u(1), f(1), u(1), f(1), u(1), u(1), v(3)] }
            }
            Self::D2dStrokeStyle1 => const { &[u(1)] },
            Self::D2dGeometry => {
                const {
                    &[
                        h(3),                                      // 4 GetBounds
                        with_float(h(6), 1),                       // 5 GetWidenedBounds
                        with_float(h(7).with_wide_argument(1), 2), // 6 StrokeContainsPoint
                        with_float(h(5).with_wide_argument(1), 3), // 7 FillContainsPoint
                        with_float(h(5), 3),                       // 8 CompareWithGeometry
                        with_float(h(5), 3),                       // 9 Simplify
                        with_float(h(4), 2),                       // 10 Tessellate
                        h(6),                                      // 11 CombineWithGeometry
                        with_float(h(4), 2),                       // 12 Outline
                        with_float(h(4), 2),                       // 13 ComputeArea
                        with_float(h(4), 2),                       // 14 ComputeLength
                        with_float(with_float(h(6), 1), 3),        // 15 ComputePointAtLength
                        with_float(h(6), 1),                       // 16 Widen
                    ]
                }
            }
            Self::D2dRectangleGeometry => const { &[v(2)] },
            Self::D2dRoundedRectangleGeometry => const { &[v(2)] },
            Self::D2dEllipseGeometry => const { &[v(2)] },
            Self::D2dPathGeometry1 => const { &[with_float(with_float(h(6), 1), 4)] },
            Self::D2dPathGeometry => const { &[h(2), h(2), h(2), h(2)] },
            Self::D2dMesh => const { &[h(2)] },
            Self::D2dTessellationSink => const { &[v(3), h(1)] },
            Self::D2dGeometryGroup => const { &[u(1), u(1), v(3)] },
            Self::D2dTransformedGeometry => const { &[v(2), v(2)] },
            Self::D2dSimplifiedGeometrySink => {
                const {
                    &[
                        v(2),                       // 3 SetFillMode
                        v(2),                       // 4 SetSegmentFlags
                        v(3).with_wide_argument(1), // 5 BeginFigure
                        v(3),                       // 6 AddLines
                        v(3),                       // 7 AddBeziers
                        v(2),                       // 8 EndFigure
                        h(1),                       // 9 Close
                    ]
                }
            }
            Self::D2dGeometrySink => {
                const { &[v(2).with_wide_argument(1), v(2), v(2), v(3), v(2)] }
            }
            Self::D2dFactory2
            | Self::D2dFactory3
            | Self::D2dFactory4
            | Self::D2dFactory8
            | Self::D2dDevice7
            | Self::D2dFactory7
            | Self::D2dDevice6
            | Self::D2dFactory6
            | Self::D2dDevice5
            | Self::D2dFactory5
            | Self::D2dDevice3 => const { &[h(3)] },
            Self::D2dDevice4 => {
                const {
                    &[
                        h(3),
                        v(2).with_wide_argument(1),
                        Signature::new(1, ReturnKind::Unsigned64),
                    ]
                }
            }
            Self::D2dSvgDocument => {
                const {
                    &[
                        h(2).with_wide_argument(1),
                        Signature::new(2, ReturnKind::Pointer), // viewport
                        h(2),
                        v(2),
                        h(3),
                        h(3),
                        h(3), // root, find, serialize, deserialize
                        h(5),
                        h(4),
                        h(4),
                        h(6), // paint, dashes, points, path
                    ]
                }
            }
            Self::D2dSvgElement => {
                const {
                    &[
                        v(2),
                        h(3),
                        u(1),
                        u(1), // 4..7 document, tag, text flag
                        v(2),
                        u(1),
                        v(2),
                        v(2),
                        h(3),
                        h(3), // 8..13 parent, children, siblings
                        h(3),
                        h(2),
                        h(3),
                        h(2),
                        h(3), // 14..18 tree mutation
                        u(3),
                        u(1),
                        h(5),
                        h(4),
                        h(2), // 19..23 specified attributes
                        h(3),
                        h(3),
                        u(1), // 24..26 text
                        // COM groups overloads in reverse declaration order.
                        h(3), // 27 set object
                        h(5), // 28 set POD
                        h(4), // 29 set string
                        h(4), // 30 get object
                        h(5), // 31 get POD
                        h(5), // 32 get string
                        h(4), // 33 get string length
                    ]
                }
            }
            Self::D2dSvgAttribute => const { &[v(2), h(2)] },
            Self::D2dSvgPaint => const { &[h(2), u(1), h(2), v(2), h(2), h(3), u(1)] },
            Self::D2dSvgStrokeDashArray => const { &[h(2), h(4), h(4), h(4), h(4), u(1)] },
            Self::D2dSvgPointCollection => const { &[h(2), h(4), h(4), u(1)] },
            Self::D2dSvgPathData => {
                const { &[h(2), h(4), h(4), u(1), h(2), h(4), h(4), u(1), h(3)] }
            }
            Self::D2dSvgGlyphStyle => {
                const { &[h(2), v(2), with_float(with_float(h(6), 2), 5), u(1), v(6)] }
            }
            Self::D2dColorContext1 => const { &[u(1), u(1), h(2)] },
            Self::D2dDeviceContext7 => {
                const { &[u(1), v(6).with_wide_argument(1), v(9).with_wide_argument(1)] }
            }
            Self::D2dDeviceContext6 => const { &[v(6)] },
            Self::D2dDeviceContext5 => const { &[h(4).with_wide_argument(2), v(2), h(3), h(3)] },
            Self::D2dDeviceContext4 => {
                const {
                    &[
                        h(2),                       // 108 CreateSvgGlyphStyle
                        v(10),                      // 109 DrawText
                        v(7).with_wide_argument(1), // 110 DrawTextLayout
                        v(6).with_wide_argument(2), // 111 DrawColorBitmapGlyphRun
                        v(7).with_wide_argument(1), // 112 DrawSvgGlyphRun
                        with_float(with_float(with_float(h(12).with_wide_argument(2), 4), 8), 9), // 113 GetColorBitmapGlyphImage
                        with_float(h(12).with_wide_argument(1), 3), // 114 GetSvgGlyphImage
                    ]
                }
            }
            Self::D2dDeviceContext3 => const { &[h(2), v(7)] },
            Self::D2dSpriteBatch => const { &[h(10), h(11), h(7), u(1), v(1)] },
            Self::D2dDevice2 => const { &[h(3), v(2), h(2)] },
            Self::D2dDeviceContext2 => {
                const {
                    &[
                        h(3), // 95 CreateInk
                        h(3), // 96 CreateInkStyle
                        h(4), // 97 CreateGradientMesh
                        h(5), // 98 CreateImageSourceFromWic
                        h(7), // 99 CreateLookupTable3D
                        h(6), // 100 CreateImageSourceFromDxgi
                        h(3), // 101 GetGradientMeshWorldBounds
                        v(4), // 102 DrawInk
                        v(2), // 103 DrawGradientMesh
                        v(4), // 104 DrawGdiMetafile
                        h(4), // 105 CreateTransformedImageSource
                    ]
                }
            }
            Self::D2dTransformedImageSource => const { &[v(2), v(2)] },
            Self::D2dImageSource => const { &[h(1), h(2)] },
            Self::D2dImageSourceFromWic => const { &[h(2), h(2), v(2)] },
            Self::D2dGdiMetafile => const { &[h(2), h(2)] },
            Self::D2dGdiMetafile1 => const { &[h(3), h(2)] },
            Self::D2dGradientMesh => const { &[u(1), h(4)] },
            Self::D2dInkStyle => const { &[v(2), v(2), v(2), u(1)] },
            Self::D2dInk => {
                const {
                    &[
                        v(2),
                        Signature::new(2, ReturnKind::Pointer),
                        h(3),
                        h(2),
                        h(4),
                        h(2),
                        u(1),
                        h(4),
                        with_float(h(5), 3),
                        h(4),
                    ]
                }
            }
            Self::D2dLookupTable3D | Self::D2dGeometryRealization => const { &[] },
            Self::D2dDevice1 => const { &[u(1), v(2), h(3)] },
            Self::D2dDeviceContext1 => {
                const {
                    &[
                        with_float(h(4), 2),
                        with_float(with_float(h(6), 2), 3),
                        v(3),
                    ]
                }
            }
            Self::D2dDevice => {
                const {
                    &[
                        h(3),
                        h(5),
                        v(2).with_wide_argument(1),
                        Signature::new(1, ReturnKind::Unsigned64),
                        v(2),
                    ]
                }
            }
            Self::D2dHwndRenderTarget => {
                const { &[u(1), h(2), Signature::new(1, ReturnKind::Pointer)] }
            }
            Self::D2dDCRenderTarget => const { &[h(3)] },
            Self::D2dGdiInteropRenderTarget => const { &[h(3), h(2)] },
            Self::D2dBitmapRenderTarget => const { &[h(2)] },
            Self::D2dRenderTarget => {
                const {
                    &[
                        h(6).with_wide_argument(1),                       // 4 CreateBitmap
                        h(4), // 5 CreateBitmapFromWicBitmap
                        h(5), // 6 CreateSharedBitmap
                        h(5), // 7 CreateBitmapBrush
                        h(4), // 8 CreateSolidColorBrush
                        h(6), // 9 CreateGradientStopCollection
                        h(5), // 10 CreateLinearGradientBrush
                        h(5), // 11 CreateRadialGradientBrush
                        h(6), // 12 CreateCompatibleRenderTarget
                        h(3), // 13 CreateLayer
                        h(2), // 14 CreateMesh
                        v(6).with_wide_argument(1).with_wide_argument(2), // 15 DrawLine
                        with_float(v(5), 3), // 16 DrawRectangle
                        v(3), // 17 FillRectangle
                        with_float(v(5), 3), // 18 DrawRoundedRectangle
                        v(3), // 19 FillRoundedRectangle
                        with_float(v(5), 3), // 20 DrawEllipse
                        v(3), // 21 FillEllipse
                        with_float(v(5), 3), // 22 DrawGeometry
                        v(4), // 23 FillGeometry
                        v(3), // 24 FillMesh
                        v(6), // 25 FillOpacityMask
                        with_float(v(6), 3), // 26 DrawBitmap
                        v(8), // 27 DrawText
                        v(5).with_wide_argument(1), // 28 DrawTextLayout
                        v(5).with_wide_argument(1), // 29 DrawGlyphRun
                        v(2), // 30 SetTransform
                        v(2), // 31 GetTransform
                        v(2), // 32 SetAntialiasMode
                        u(1), // 33 GetAntialiasMode
                        v(2), // 34 SetTextAntialiasMode
                        u(1), // 35 GetTextAntialiasMode
                        v(2), // 36 SetTextRenderingParams
                        v(2), // 37 GetTextRenderingParams
                        v(3).with_wide_argument(1).with_wide_argument(2), // 38 SetTags
                        v(3), // 39 GetTags
                        v(3), // 40 PushLayer
                        v(1), // 41 PopLayer
                        h(3), // 42 Flush
                        v(2), // 43 SaveDrawingState
                        v(2), // 44 RestoreDrawingState
                        v(3), // 45 PushAxisAlignedClip
                        v(1), // 46 PopAxisAlignedClip
                        v(2), // 47 Clear
                        v(1), // 48 BeginDraw
                        h(3), // 49 EndDraw
                        Signature::new(2, ReturnKind::Pointer), // 50 GetPixelFormat
                        with_float(with_float(v(3), 1), 2), // 51 SetDpi
                        v(3), // 52 GetDpi
                        Signature::new(2, ReturnKind::Pointer), // 53 GetSize
                        Signature::new(2, ReturnKind::Pointer), // 54 GetPixelSize
                        u(1), // 55 GetMaximumBitmapSize
                        u(2), // 56 IsSupported
                    ]
                }
            }
            Self::D2dDeviceContext => {
                const {
                    &[
                        h(6).with_wide_argument(1), // 57 CreateBitmap
                        h(4),                       // 58 CreateBitmapFromWicBitmap
                        h(5),                       // 59 CreateColorContext
                        h(3),                       // 60 CreateColorContextFromFilename
                        h(3),                       // 61 CreateColorContextFromWicColorContext
                        h(4),                       // 62 CreateBitmapFromDxgiSurface
                        h(3),                       // 63 CreateEffect
                        h(9),                       // 64 CreateGradientStopCollection
                        h(5),                       // 65 CreateImageBrush
                        h(5),                       // 66 CreateBitmapBrush
                        h(2),                       // 67 CreateCommandList
                        u(2),                       // 68 IsDxgiFormatSupported
                        u(2),                       // 69 IsBufferPrecisionSupported
                        h(3),                       // 70 GetImageLocalBounds
                        h(3),                       // 71 GetImageWorldBounds
                        h(5).with_wide_argument(1), // 72 GetGlyphRunWorldBounds
                        v(2),                       // 73 GetDevice
                        v(2),                       // 74 SetTarget
                        v(2),                       // 75 GetTarget
                        v(2),                       // 76 SetRenderingControls
                        v(2),                       // 77 GetRenderingControls
                        v(2),                       // 78 SetPrimitiveBlend
                        u(1),                       // 79 GetPrimitiveBlend
                        v(2),                       // 80 SetUnitMode
                        u(1),                       // 81 GetUnitMode
                        v(6).with_wide_argument(1), // 82 DrawGlyphRun
                        v(6),                       // 83 DrawImage
                        v(3),                       // 84 DrawGdiMetafile
                        with_float(v(7), 3),        // 85 DrawBitmap
                        v(3),                       // 86 PushLayer
                        h(4),                       // 87 InvalidateEffectInputRectangle
                        h(3),                       // 88 GetEffectInvalidRectangleCount
                        h(4),                       // 89 GetEffectInvalidRectangles
                        h(6),                       // 90 GetEffectRequiredInputRectangles
                        v(5),                       // 91 FillOpacityMask
                    ]
                }
            }
            Self::D2dProperties => {
                const {
                    &[
                        u(1), // 3 GetPropertyCount
                        h(4), // 4 GetPropertyName
                        u(2), // 5 GetPropertyNameLength
                        u(2), // 6 GetType
                        u(2), // 7 GetPropertyIndex
                        h(5), // 8 SetValueByName
                        h(5), // 9 SetValue
                        h(5), // 10 GetValueByName
                        h(5), // 11 GetValue
                        u(2), // 12 GetValueSize
                        h(3), // 13 GetSubProperties
                    ]
                }
            }
            Self::D2dEffect => const { &[v(4), h(2), v(3), u(1), v(2)] },
            Self::D2dColorContext => const { &[u(1), u(1), h(3)] },
            Self::WriteGdiInterop => const { &[h(3), h(4), h(3), h(3), h(5)] },
            Self::WriteGdiInterop1 => const { &[h(4), h(3), h(3), h(4)] },
            Self::WriteBitmapRenderTarget => {
                const {
                    &[
                        with_float(with_float(h(8), 1), 2),
                        Signature::new(1, ReturnKind::Pointer),
                        f(1),
                        with_float(h(2), 1),
                        h(2),
                        h(2),
                        h(2),
                        h(3),
                    ]
                }
            }
            Self::WriteBitmapRenderTarget1 => const { &[u(1), h(2)] },
            Self::WriteFactory => {
                const {
                    &[
                        h(3),                                              // 3 GetSystemFontCollection
                        h(5), // 4 CreateCustomFontCollection
                        h(2), // 5 RegisterFontCollectionLoader
                        h(2), // 6 UnregisterFontCollectionLoader
                        h(4), // 7 CreateFontFileReference
                        h(5), // 8 CreateCustomFontFileReference
                        h(7), // 9 CreateFontFace
                        h(2), // 10 CreateRenderingParams
                        h(3), // 11 CreateMonitorRenderingParams
                        with_float(with_float(with_float(h(7), 1), 2), 3), // 12 CreateCustomRenderingParams
                        h(2),                // 13 RegisterFontFileLoader
                        h(2),                // 14 UnregisterFontFileLoader
                        h(9),                // 15 CreateTextFormat
                        h(2),                // 16 CreateTypography
                        h(2),                // 17 GetGdiInterop
                        h(7),                // 18 CreateTextLayout
                        h(10),               // 19 CreateGdiCompatibleTextLayout
                        h(3),                // 20 CreateEllipsisTrimmingSign
                        h(2),                // 21 CreateTextAnalyzer
                        h(5),                // 22 CreateNumberSubstitution
                        with_float(h(9), 2), // 23 CreateGlyphRunAnalysis
                    ]
                }
            }
            Self::WriteFontFallback1 => const { &[h(11)] },
            Self::WriteFontFallback => const { &[h(12)] },
            Self::WriteFontFallbackBuilder => const { &[h(9), h(2), h(2)] },
            Self::WriteFontCollection => const { &[u(1), h(3), h(4), h(3)] },
            Self::WriteInlineObject => {
                const { &[with_float(with_float(h(8), 3), 4), h(2), h(2), h(3)] }
            }
            Self::WriteFontList => const { &[h(2), u(1), h(3)] },
            Self::WriteFontFamily => const { &[h(2), h(5), h(5)] },
            Self::WriteLocalizedStrings => {
                const {
                    &[
                        u(1), // 3 GetCount
                        h(4), // 4 FindLocaleName
                        h(3), // 5 GetLocaleNameLength
                        h(4), // 6 GetLocaleName
                        h(3), // 7 GetStringLength
                        h(4), // 8 GetString
                    ]
                }
            }
            Self::WriteFont1 => const { &[v(2), v(2), h(4), u(1)] },
            Self::WriteFont3 => const { &[u(1), h(2), u(2), h(2), u(2), u(1)] },
            Self::WriteFontList1 | Self::WriteFontFamily1 => const { &[u(2), h(3), h(3)] },
            Self::WriteFontCollection1 => const { &[h(2), h(3)] },
            Self::WriteRenderingParams3 => const { &[u(1)] },
            Self::WriteFontDownloadQueue => {
                const {
                    &[
                        h(3),
                        h(2),
                        u(1),
                        h(2),
                        h(1),
                        Signature::new(1, ReturnKind::Unsigned64),
                    ]
                }
            }
            Self::WriteFontFaceReference => {
                const {
                    &[
                        h(2),
                        h(3),
                        u(2),
                        u(1),
                        u(1),
                        h(2),
                        Signature::new(1, ReturnKind::Unsigned64),
                        Signature::new(1, ReturnKind::Unsigned64),
                        h(2),
                        u(1),
                        h(1),
                        h(3),
                        h(3),
                        h(3).with_wide_argument(1).with_wide_argument(2),
                    ]
                }
            }
            Self::WriteFontSet => {
                const { &[u(1), h(3), h(4), h(4), h(3), h(4), h(5), h(3), h(6), h(4)] }
            }
            Self::WriteFontSet1 => {
                const {
                    &[
                        h(5),
                        h(2),
                        h(4),
                        h(5),
                        h(5),
                        h(7),
                        h(7),
                        h(5),
                        h(4),
                        h(3),
                        h(3),
                        h(3),
                        u(2),
                    ]
                }
            }
            Self::WriteFontSetBuilder2 => const { &[h(10), h(2)] },
            Self::WriteFontSetBuilder => const { &[h(4), h(2), h(2), h(2)] },
            Self::WriteFontSetBuilder1 => const { &[h(2)] },
            Self::WriteStringList => const { &[u(1), h(3), h(4), h(3), h(4)] },
            Self::WriteColorGlyphRunEnumerator1 => const { &[h(2)] },
            Self::WriteFontFaceReference1 => const { &[h(2), u(1), h(3)] },
            Self::WriteFontResource => {
                const {
                    &[
                        h(2),
                        u(1),
                        u(1),
                        h(3),
                        h(3),
                        u(2),
                        h(3),
                        u(2),
                        h(5),
                        u(1),
                        h(5),
                        h(5),
                    ]
                }
            }
            Self::WriteFontFace5 => const { &[u(1), h(3), u(1), h(2), u(2)] },
            Self::WriteFontFace4 => const { &[h(5), u(1), h(6), v(2)] },
            Self::WriteAsyncResult => const { &[Signature::new(1, ReturnKind::Pointer), h(1)] },
            Self::WriteFontSet4 => const { &[with_float(u(8), 6), h(6)] },
            Self::WriteFontSet3 => const { &[u(2), u(2), h(4)] },
            Self::WriteFactory8 => const { &[h(10).with_wide_argument(1)] },
            Self::WriteFactory7 => const { &[h(3), h(4)] },
            Self::WriteFontCollection3 | Self::WriteFontSet2 => {
                const { &[Signature::new(1, ReturnKind::Pointer)] }
            }
            Self::WriteFactory6 => {
                const { &[h(7), h(4), h(3), h(4), h(4), h(2), with_float(h(8), 5)] }
            }
            Self::WriteFontFamily2 => const { &[h(4), h(2)] },
            Self::WriteFontList2 => const { &[h(2)] },
            Self::WriteFontCollection2 => const { &[h(3), h(5), u(1), h(2)] },
            Self::WritePaintReader => {
                const { &[h(6), h(2), h(2), h(3), h(3), h(3), h(1), h(4), h(4)] }
            }
            Self::WriteFontFace7 => const { &[u(2), h(4)] },
            Self::WriteFontFace6 => const { &[h(3), h(3)] },
            Self::WriteFactory5 => const { &[h(2), h(2), h(4), u(3), h(5)] },
            Self::WriteInMemoryFontFileLoader => const { &[h(6), u(1)] },
            Self::WriteRemoteFontFileLoader => const { &[h(4), h(4), h(5)] },
            Self::WriteRemoteFontFileStream => {
                const {
                    &[
                        h(2),
                        h(5).with_wide_argument(1).with_wide_argument(2),
                        u(1),
                        h(5),
                    ]
                }
            }
            Self::WriteFactory4 => {
                const {
                    &[
                        h(9).with_wide_argument(1),
                        h(4).with_wide_argument(2),
                        h(6).with_wide_argument(3),
                    ]
                }
            }
            Self::WriteFontFace3 => {
                const {
                    &[
                        h(2),
                        v(2),
                        u(1),
                        u(1),
                        u(1),
                        h(2),
                        h(2),
                        h(4),
                        u(2),
                        with_float(with_float(with_float(h(11), 1), 2), 3),
                        u(2),
                        u(2),
                        h(5),
                        h(5),
                    ]
                }
            }
            Self::WriteFactory3 => {
                const {
                    &[
                        h(10),
                        with_float(with_float(with_float(h(9), 1), 2), 3),
                        h(5),
                        h(6),
                        h(2),
                        h(2),
                        h(3),
                        h(4),
                        h(2),
                    ]
                }
            }
            Self::WriteFont => {
                const {
                    &[
                        h(2), // 3 GetFontFamily
                        u(1), // 4 GetWeight
                        u(1), // 5 GetStretch
                        u(1), // 6 GetStyle
                        u(1), // 7 IsSymbolFont
                        h(2), // 8 GetFaceNames
                        h(4), // 9 GetInformationalStrings
                        u(1), // 10 GetSimulations
                        v(2), // 11 GetMetrics
                        h(3), // 12 HasCharacter
                        h(2), // 13 CreateFontFace
                    ]
                }
            }
            Self::WriteFontFile => const { &[h(3), h(2), h(5)] },
            Self::WriteFontFileLoader => const { &[h(4)] },
            Self::WriteFontFileStream => {
                const {
                    &[
                        h(5).with_wide_argument(2).with_wide_argument(3),
                        v(2),
                        h(2),
                        h(2),
                    ]
                }
            }
            Self::WriteFontFace => {
                const {
                    &[
                        u(1),                               // 3 GetType
                        h(3),                               // 4 GetFiles
                        u(1),                               // 5 GetIndex
                        u(1),                               // 6 GetSimulations
                        u(1),                               // 7 IsSymbolFont
                        v(2),                               // 8 GetMetrics
                        u(1),                               // 9 GetGlyphCount
                        h(5),                               // 10 GetDesignGlyphMetrics
                        h(4),                               // 11 GetGlyphIndices
                        h(6),                               // 12 TryGetFontTable
                        v(2),                               // 13 ReleaseFontTable
                        with_float(h(9), 1),                // 14 GetGlyphRunOutline
                        with_float(with_float(h(6), 1), 2), // 15 GetRecommendedRenderingMode
                        with_float(with_float(h(5), 1), 2), // 16 GetGdiCompatibleMetrics
                        with_float(with_float(h(9), 1), 2), // 17 GetGdiCompatibleGlyphMetrics
                    ]
                }
            }
            Self::WriteTextFormat => {
                const {
                    &[
                        h(2),                               // 3 SetTextAlignment
                        h(2),                               // 4 SetParagraphAlignment
                        h(2),                               // 5 SetWordWrapping
                        h(2),                               // 6 SetReadingDirection
                        h(2),                               // 7 SetFlowDirection
                        with_float(h(2), 1),                // 8 SetIncrementalTabStop
                        h(3),                               // 9 SetTrimming
                        with_float(with_float(h(4), 2), 3), // 10 SetLineSpacing
                        u(1),                               // 11 GetTextAlignment
                        u(1),                               // 12 GetParagraphAlignment
                        u(1),                               // 13 GetWordWrapping
                        u(1),                               // 14 GetReadingDirection
                        u(1),                               // 15 GetFlowDirection
                        f(1),                               // 16 GetIncrementalTabStop
                        h(3),                               // 17 GetTrimming
                        h(4),                               // 18 GetLineSpacing
                        h(2),                               // 19 GetFontCollection
                        u(1),                               // 20 GetFontFamilyNameLength
                        h(3),                               // 21 GetFontFamilyName
                        u(1),                               // 22 GetFontWeight
                        u(1),                               // 23 GetFontStyle
                        u(1),                               // 24 GetFontStretch
                        f(1),                               // 25 GetFontSize
                        u(1),                               // 26 GetLocaleNameLength
                        h(3),                               // 27 GetLocaleName
                    ]
                }
            }
            Self::WriteTextLayout => {
                const {
                    &[
                        with_float(h(2), 1),                       // 28 SetMaxWidth
                        with_float(h(2), 1),                       // 29 SetMaxHeight
                        h(3).with_wide_argument(2),                // 30 SetFontCollection
                        h(3).with_wide_argument(2),                // 31 SetFontFamilyName
                        h(3).with_wide_argument(2),                // 32 SetFontWeight
                        h(3).with_wide_argument(2),                // 33 SetFontStyle
                        h(3).with_wide_argument(2),                // 34 SetFontStretch
                        with_float(h(3), 1).with_wide_argument(2), // 35 SetFontSize
                        h(3).with_wide_argument(2),                // 36 SetUnderline
                        h(3).with_wide_argument(2),                // 37 SetStrikethrough
                        h(3).with_wide_argument(2),                // 38 SetDrawingEffect
                        h(3).with_wide_argument(2),                // 39 SetInlineObject
                        h(3).with_wide_argument(2),                // 40 SetTypography
                        h(3).with_wide_argument(2),                // 41 SetLocaleName
                        f(1),                                      // 42 GetMaxWidth
                        f(1),                                      // 43 GetMaxHeight
                        h(4),                                      // 44 GetFontCollection
                        h(4),                                      // 45 GetFontFamilyNameLength
                        h(5),                                      // 46 GetFontFamilyName
                        h(4),                                      // 47 GetFontWeight
                        h(4),                                      // 48 GetFontStyle
                        h(4),                                      // 49 GetFontStretch
                        h(4),                                      // 50 GetFontSize
                        h(4),                                      // 51 GetUnderline
                        h(4),                                      // 52 GetStrikethrough
                        h(4),                                      // 53 GetDrawingEffect
                        h(4),                                      // 54 GetInlineObject
                        h(4),                                      // 55 GetTypography
                        h(4),                                      // 56 GetLocaleNameLength
                        h(5),                                      // 57 GetLocaleName
                        with_float(h(5), 3),                       // 58 Draw
                        h(4),                                      // 59 GetLineMetrics
                        h(2),                                      // 60 GetMetrics
                        h(2),                                      // 61 GetOverhangMetrics
                        h(4),                                      // 62 GetClusterMetrics
                        h(2),                                      // 63 DetermineMinWidth
                        with_float(with_float(h(6), 1), 2),        // 64 HitTestPoint
                        h(6),                                      // 65 HitTestTextPosition
                        with_float(h(8), 3),                       // 66 HitTestTextRange
                    ]
                }
            }
            Self::WriteTypography => const { &[h(2).with_wide_argument(1), u(1), h(3)] },
            Self::WriteNumberSubstitution => &[],
            Self::WriteTextAnalyzer => {
                const {
                    &[
                        h(5),  // 3 AnalyzeScript
                        h(5),  // 4 AnalyzeBidi
                        h(5),  // 5 AnalyzeNumberSubstitution
                        h(5),  // 6 AnalyzeLineBreakpoints
                        h(18), // 7 GetGlyphs
                        h(19), // 8 GetGlyphPlacements
                        h(22), // 9 GetGdiCompatibleGlyphPlacements
                    ]
                }
            }
            Self::WriteTextAnalyzer1 => {
                const {
                    &[
                        with_float(with_float(with_float(h(12), 1), 2), 3), // 10 ApplyCharacterSpacing
                        h(9).with_wide_argument(5),                         // 11 GetBaseline
                        h(5),                       // 12 AnalyzeVerticalGlyphOrientation
                        h(4),                       // 13 GetGlyphOrientationTransform
                        h(3).with_wide_argument(1), // 14 GetScriptProperties
                        h(7),                       // 15 GetTextComplexity
                        with_float(h(10), 2).with_wide_argument(3), // 16 GetJustificationOpportunities
                        with_float(h(8), 1),                        // 17 JustifyGlyphAdvances
                        with_float(h(18), 2).with_wide_argument(3), // 18 GetJustifiedGlyphs
                    ]
                }
            }
            Self::WriteTextAnalyzer2 => {
                const {
                    &[
                        with_float(with_float(h(6), 3), 4), // 19 GetGlyphOrientationTransform
                        h(7).with_wide_argument(2),         // 20 GetTypographicFeatures
                        h(8).with_wide_argument(2),         // 21 CheckTypographicFeature
                    ]
                }
            }
            Self::WriteRenderingParams1 => const { &[f(1)] },
            Self::WriteRenderingParams2 => const { &[u(1)] },
            Self::WriteRenderingParams => const { &[f(1), f(1), f(1), u(1), u(1)] },
            Self::WriteGlyphRunAnalysis => const { &[h(3), h(5), h(5)] },
            Self::WriteFactory1 => {
                const { &[h(3), with_float(with_float(with_float(h(8), 1), 2), 3)] }
            }
            Self::WriteFactory2 => {
                const {
                    &[
                        h(2),
                        h(2),
                        with_float(with_float(h(9), 1), 2),
                        with_float(with_float(with_float(h(9), 1), 2), 3),
                        h(10),
                    ]
                }
            }
            Self::WriteFontFace1 => {
                const {
                    &[
                        v(2),                                              // 18 GetMetrics
                        with_float(with_float(h(5), 1), 2), // 19 GetGdiCompatibleMetrics
                        v(2),                               // 20 GetCaretMetrics
                        h(4),                               // 21 GetUnicodeRanges
                        u(1),                               // 22 IsMonospacedFont
                        h(5),                               // 23 GetDesignGlyphAdvances
                        with_float(with_float(h(9), 1), 2), // 24 GetGdiCompatibleGlyphAdvances
                        h(4),                               // 25 GetKerningPairAdjustments
                        u(1),                               // 26 HasKerningPairs
                        with_float(with_float(with_float(h(9), 1), 2), 3), // 27 GetRecommendedRenderingMode
                        h(4), // 28 GetVerticalGlyphVariants
                        u(1), // 29 HasVerticalGlyphVariants
                    ]
                }
            }
            Self::WriteFontFace2 => {
                const {
                    &[
                        u(1),
                        u(1),
                        u(1),
                        h(5),
                        with_float(with_float(with_float(h(11), 1), 2), 3),
                    ]
                }
            }
            Self::WriteTextLayout1 => {
                const {
                    &[
                        h(3).with_wide_argument(2),
                        h(4),
                        with_float(with_float(with_float(h(5), 1), 2), 3).with_wide_argument(4),
                        h(6),
                    ]
                }
            }
            Self::WriteTextLayout2 => {
                const {
                    &[
                        h(2), // 71 GetMetrics
                        h(2), // 72 SetVerticalGlyphOrientation
                        u(1), // 73 GetVerticalGlyphOrientation
                        h(2), // 74 SetLastLineWrapping
                        u(1), // 75 GetLastLineWrapping
                        h(2), // 76 SetOpticalAlignment
                        u(1), // 77 GetOpticalAlignment
                        h(2), // 78 SetFontFallback
                        h(2), // 79 GetFontFallback
                    ]
                }
            }
            Self::WriteTextLayout3 => const { &[h(1), h(2), h(2), h(4)] },
            Self::WriteTextFormat2 => const { &[h(2), h(2)] },
            Self::WriteTextLayout4 => {
                const { &[h(4).with_wide_argument(3), u(2), h(5), u(1), h(2)] }
            }
            Self::WriteTextFormat3 => const { &[h(3), u(1), h(3), u(1), h(2)] },
            Self::WriteTextFormat1 => {
                const {
                    &[
                        h(2), // 28 SetVerticalGlyphOrientation
                        u(1), // 29 GetVerticalGlyphOrientation
                        h(2), // 30 SetLastLineWrapping
                        u(1), // 31 GetLastLineWrapping
                        h(2), // 32 SetOpticalAlignment
                        u(1), // 33 GetOpticalAlignment
                        h(2), // 34 SetFontFallback
                        h(2), // 35 GetFontFallback
                    ]
                }
            }
            Self::WriteColorGlyphRunEnumerator => const { &[h(2), h(2)] },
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
            Self::Device12_2 => const { &[h(4)] }, // 47 CreatePipelineState
            Self::Device12_3 => {
                const {
                    &[
                        h(4),                       // 48 OpenExistingHeapFromAddress
                        h(4),                       // 49 OpenExistingHeapFromFileMapping
                        h(6).with_wide_argument(5), // 50 EnqueueMakeResident
                    ]
                }
            }
            Self::Device12_4 => {
                const {
                    &[
                        h(6),                                   // 51 CreateCommandList1
                        h(4),                                   // 52 CreateProtectedResourceSession
                        h(9),                                   // 53 CreateCommittedResource1
                        h(5),                                   // 54 CreateHeap1
                        h(7),                                   // 55 CreateReservedResource1
                        Signature::new(6, ReturnKind::Pointer), // 56 GetResourceAllocationInfo1
                    ]
                }
            }
            Self::Device12_5 => {
                const {
                    &[
                        h(4), // 57 CreateLifetimeTracker
                        v(1), // 58 RemoveDevice
                        h(3), // 59 EnumerateMetaCommands
                        h(6), // 60 EnumerateMetaCommandParameters
                        h(7), // 61 CreateMetaCommand
                        h(4), // 62 CreateStateObject
                        v(3), // 63 GetRaytracingAccelerationStructurePrebuildInfo
                        u(3), // 64 CheckDriverMatchingIdentifier
                    ]
                }
            }
            Self::Device12_6 => const { &[h(5)] }, // 65 SetBackgroundProcessingMode
            Self::Device12_7 => {
                const {
                    &[
                        h(5), // 66 AddToStateObject
                        h(4), // 67 CreateProtectedResourceSession1
                    ]
                }
            }
            Self::Device12_8 => {
                const {
                    &[
                        Signature::new(6, ReturnKind::Pointer), // 68 GetResourceAllocationInfo2
                        h(9),                                   // 69 CreateCommittedResource2
                        h(8).with_wide_argument(2),             // 70 CreatePlacedResource1
                        v(4), // 71 CreateSamplerFeedbackUnorderedAccessView
                        v(9).with_wide_argument(4), // 72 GetCopyableFootprints1
                    ]
                }
            }
            Self::Device12_9 => {
                const {
                    &[
                        h(4), // 73 CreateShaderCacheSession
                        h(3), // 74 ShaderCacheControl
                        h(5), // 75 CreateCommandQueue1
                    ]
                }
            }
            Self::Device12_10 => {
                const {
                    &[
                        h(11),                       // 76 CreateCommittedResource3
                        h(10).with_wide_argument(2), // 77 CreatePlacedResource2
                        h(9),                        // 78 CreateReservedResource2
                    ]
                }
            }
            Self::SdkConfiguration12 => const { &[h(3)] },
            Self::SdkConfiguration12_1 => const { &[h(5), v(1)] },
            Self::DeviceFactory12 => const { &[h(1), h(1), h(2), u(1), h(4), h(5), h(5)] },
            Self::Device12_11 => const { &[v(3)] },
            Self::Device12_12 => const { &[Signature::new(8, ReturnKind::Pointer)] },
            Self::Device12_13 => const { &[h(5)] },
            Self::Device12_14 => const { &[h(7)] },
            Self::Device12_15 => {
                const {
                    &[
                        h(2),
                        h(2),
                        h(4),
                        h(5),
                        h(3),
                        h(3),
                        h(4),
                        h(4),
                        h(4),
                        h(5),
                        h(6),
                    ]
                }
            }
            Self::Device12_16 => {
                const {
                    &[
                        h(3),
                        h(4),
                        h(11),
                        h(10).with_wide_argument(2),
                        Signature::new(8, ReturnKind::Pointer),
                        v(9).with_wide_argument(4),
                        h(5),
                        h(4),
                        h(2),
                        h(5), // 103 CheckFeatureSupport1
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
            Self::Resource12_1 => const { &[h(3)] }, // 15 GetProtectedResourceSession
            Self::Resource12_2 => const { &[Signature::new(2, ReturnKind::Pointer)] }, // 16 GetDesc1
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
            Self::GraphicsCommandList12_1 => {
                const {
                    &[
                        v(8).with_wide_argument(2).with_wide_argument(4), // 60 AtomicCopyBufferUINT
                        v(8).with_wide_argument(2).with_wide_argument(4), // 61 AtomicCopyBufferUINT64
                        with_float(with_float(v(3), 1), 2),               // 62 OMSetDepthBounds
                        v(4),                                             // 63 SetSamplePositions
                        v(10), // 64 ResolveSubresourceRegion
                        v(2),  // 65 SetViewInstanceMask
                    ]
                }
            }
            Self::GraphicsCommandList12_2 => const { &[v(4)] }, // 66 WriteBufferImmediate
            Self::GraphicsCommandList12_3 => const { &[v(2)] }, // 67 SetProtectedResourceSession
            Self::GraphicsCommandList12_4 => {
                const {
                    &[
                        v(5),                                             // 68 BeginRenderPass
                        v(1),                                             // 69 EndRenderPass
                        v(4), // 70 InitializeMetaCommand
                        v(4), // 71 ExecuteMetaCommand
                        v(4), // 72 BuildRaytracingAccelerationStructure
                        v(4), // 73 EmitRaytracingAccelerationStructurePostbuildInfo
                        v(4).with_wide_argument(1).with_wide_argument(2), // 74 CopyRaytracingAccelerationStructure
                        v(2),                                             // 75 SetPipelineState1
                        v(2),                                             // 76 DispatchRays
                    ]
                }
            }
            Self::GraphicsCommandList12_5 => {
                const {
                    &[
                        v(3), // 77 RSSetShadingRate
                        v(2), // 78 RSSetShadingRateImage
                    ]
                }
            }
            Self::GraphicsCommandList12_6 => const { &[v(4)] }, // 79 DispatchMesh
            Self::GraphicsCommandList12_7 => const { &[v(3)] }, // 80 Barrier
            Self::GraphicsCommandList12_8 => const { &[v(3)] }, // 81 OMSetFrontAndBackStencilRef
            Self::GraphicsCommandList12_9 => {
                const { &[with_float(with_float(with_float(v(4), 1), 2), 3), v(2)] }
            }
            Self::GraphicsCommandList12_10 => const { &[v(2), v(2)] },
            Self::GraphicsCommandList12_11 => const { &[v(6), v(5).with_wide_argument(4)] }, // 86 WaitBarrier / 87 SignalBarrier
            Self::GraphicsCommandList12_12 => {
                const {
                    &[
                        v(7),
                        v(3),
                        v(4),                       // 88-90 batched copies
                        v(7).with_wide_argument(5), // 91 CopyTilesAsync
                        v(10),
                        v(7).with_wide_argument(6), // 92-93 region and query resolves
                        with_float(v(6), 2),
                        v(5),
                        v(3),
                        v(3), // 94-97 clears and fills
                    ]
                }
            }
            Self::CommandSignature12 | Self::QueryHeap12 => &[],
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
            Self::StateObject12 => &[],
            Self::StateObjectProperties12 => {
                const {
                    &[
                        Signature::new(2, ReturnKind::Pointer),
                        Signature::new(2, ReturnKind::Unsigned64),
                        Signature::new(1, ReturnKind::Unsigned64),
                        v(2).with_wide_argument(1),
                    ]
                }
            }
            // GetProgramIdentifier returns a 32-byte aggregate via hidden storage.
            Self::StateObjectProperties12_1 => const { &[Signature::new(3, ReturnKind::Pointer)] },
            Self::StateObjectProperties12_2 => const { &[h(4), h(4)] },
            Self::PipelineState12 => {
                const {
                    &[
                        h(2), // 8 GetCachedBlob
                    ]
                }
            }
            Self::PipelineState12_1 => const { &[h(3)] }, // 9 GetRootSignature
            Self::Blob => const { &[Signature::new(1, ReturnKind::Pointer); 2] },
            Self::RootDeserializer12 => const { &[Signature::new(1, ReturnKind::Pointer)] },
            Self::VersionedRootDeserializer12 => {
                const { &[h(3), Signature::new(1, ReturnKind::Pointer)] }
            }
            Self::RootSignature12 => &[],
            Self::RootSignature12_1 => const { &[Signature::new(1, ReturnKind::Pointer), h(3)] },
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
