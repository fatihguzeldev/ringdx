use super::super::{
    ContextMethod, DeviceMethod, Interface,
    frame::{ReturnKind, Signature},
};

#[derive(Clone, Copy)]
pub(super) enum Call {
    Context(ContextMethod),
    Device(DeviceMethod),
    Special(Special, Signature),
}

#[derive(Clone, Copy)]
pub(super) enum Special {
    ShaderSet,
    ShaderGet,
    SetViewports,
    GetViewports,
    GetStreamOutput,
    GetPrivateData,
    SetPrivateData,
    SetPrivateDataInterface,
    CreateBuffer,
    CreateShader,
    CreateGeometryWithOutput,
    CreateBlend,
    CreateQuery,
    OpenSharedResource,
    SetTextFilterSize,
    GetTextFilterSize,
    CreateShaderResourceView1,
    CreateBlend1,
}

impl Call {
    pub(super) fn signature(self) -> Option<Signature> {
        match self {
            Self::Context(method) => Interface::DeviceContext.signature(method as u32),
            Self::Device(method) => Interface::Device.signature(method as u32),
            Self::Special(_, signature) => Some(signature),
        }
    }
}

// ID3D10Device and ID3D10Device1 in SDK vtable order.
pub(in crate::direct3d11::abi) const CLEAR_STATE_SLOT: u32 = 69;

pub(super) fn device_call(slot: u32) -> Option<Call> {
    use Call::{Context, Device};
    use ReturnKind::{HResult, Void};
    use Special::*;
    let special = |method, count, kind| Call::Special(method, Signature::new(count, kind));
    Some(match slot {
        3 => Context(ContextMethod::VSSetConstantBuffers),
        4 => Context(ContextMethod::PSSetShaderResources),
        5 => special(ShaderSet, 2, Void), // PSSetShader
        6 => Context(ContextMethod::PSSetSamplers),
        7 => special(ShaderSet, 2, Void), // VSSetShader
        8 => Context(ContextMethod::DrawIndexed),
        9 => Context(ContextMethod::Draw),
        10 => Context(ContextMethod::PSSetConstantBuffers),
        11 => Context(ContextMethod::IASetInputLayout),
        12 => Context(ContextMethod::IASetVertexBuffers),
        13 => Context(ContextMethod::IASetIndexBuffer),
        14 => Context(ContextMethod::DrawIndexedInstanced),
        15 => Context(ContextMethod::DrawInstanced),
        16 => Context(ContextMethod::GSSetConstantBuffers),
        17 => special(ShaderSet, 2, Void), // GSSetShader
        18 => Context(ContextMethod::IASetPrimitiveTopology),
        19 => Context(ContextMethod::VSSetShaderResources),
        20 => Context(ContextMethod::VSSetSamplers),
        21 => Context(ContextMethod::SetPredication),
        22 => Context(ContextMethod::GSSetShaderResources),
        23 => Context(ContextMethod::GSSetSamplers),
        24 => Context(ContextMethod::OMSetRenderTargets),
        25 => Context(ContextMethod::OMSetBlendState),
        26 => Context(ContextMethod::OMSetDepthStencilState),
        27 => Context(ContextMethod::SOSetTargets),
        28 => Context(ContextMethod::DrawAuto),
        29 => Context(ContextMethod::RSSetState),
        30 => special(SetViewports, 3, Void), // RSSetViewports
        31 => Context(ContextMethod::RSSetScissorRects),
        32 => Context(ContextMethod::CopySubresourceRegion),
        33 => Context(ContextMethod::CopyResource),
        34 => Context(ContextMethod::UpdateSubresource),
        35 => Context(ContextMethod::ClearRenderTargetView),
        36 => Context(ContextMethod::ClearDepthStencilView),
        37 => Context(ContextMethod::GenerateMips),
        38 => Context(ContextMethod::ResolveSubresource),
        39 => Context(ContextMethod::VSGetConstantBuffers),
        40 => Context(ContextMethod::PSGetShaderResources),
        41 => special(ShaderGet, 2, Void), // PSGetShader
        42 => Context(ContextMethod::PSGetSamplers),
        43 => special(ShaderGet, 2, Void), // VSGetShader
        44 => Context(ContextMethod::PSGetConstantBuffers),
        45 => Context(ContextMethod::IAGetInputLayout),
        46 => Context(ContextMethod::IAGetVertexBuffers),
        47 => Context(ContextMethod::IAGetIndexBuffer),
        48 => Context(ContextMethod::GSGetConstantBuffers),
        49 => special(ShaderGet, 2, Void), // GSGetShader
        50 => Context(ContextMethod::IAGetPrimitiveTopology),
        51 => Context(ContextMethod::VSGetShaderResources),
        52 => Context(ContextMethod::VSGetSamplers),
        53 => Context(ContextMethod::GetPredication),
        54 => Context(ContextMethod::GSGetShaderResources),
        55 => Context(ContextMethod::GSGetSamplers),
        56 => Context(ContextMethod::OMGetRenderTargets),
        57 => Context(ContextMethod::OMGetBlendState),
        58 => Context(ContextMethod::OMGetDepthStencilState),
        59 => special(GetStreamOutput, 4, Void), // SOGetTargets
        60 => Context(ContextMethod::RSGetState),
        61 => special(GetViewports, 3, Void), // RSGetViewports
        62 => Context(ContextMethod::RSGetScissorRects),
        63 => Device(DeviceMethod::GetDeviceRemovedReason),
        64 => Device(DeviceMethod::SetExceptionMode),
        65 => Device(DeviceMethod::GetExceptionMode),
        66 => special(GetPrivateData, 4, HResult), // GetPrivateData
        67 => special(SetPrivateData, 4, HResult), // SetPrivateData
        68 => special(SetPrivateDataInterface, 3, HResult), // SetPrivateDataInterface
        CLEAR_STATE_SLOT => Context(ContextMethod::ClearState),
        70 => Context(ContextMethod::Flush),
        71 => special(CreateBuffer, 4, HResult), // CreateBuffer
        72 => Device(DeviceMethod::CreateTexture1D),
        73 => Device(DeviceMethod::CreateTexture2D),
        74 => Device(DeviceMethod::CreateTexture3D),
        75 => Device(DeviceMethod::CreateShaderResourceView),
        76 => Device(DeviceMethod::CreateRenderTargetView),
        77 => Device(DeviceMethod::CreateDepthStencilView),
        78 => Device(DeviceMethod::CreateInputLayout),
        79 => special(CreateShader, 4, HResult), // CreateVertexShader
        80 => special(CreateShader, 4, HResult), // CreateGeometryShader
        81 => special(CreateGeometryWithOutput, 7, HResult), // CreateGeometryShaderWithStreamOutput
        82 => special(CreateShader, 4, HResult), // CreatePixelShader
        83 => special(CreateBlend, 3, HResult),  // CreateBlendState
        84 => Device(DeviceMethod::CreateDepthStencilState),
        85 => Device(DeviceMethod::CreateRasterizerState),
        86 => Device(DeviceMethod::CreateSamplerState),
        87 => special(CreateQuery, 3, HResult), // CreateQuery
        88 => special(CreateQuery, 3, HResult), // CreatePredicate
        89 => Device(DeviceMethod::CreateCounter),
        90 => Device(DeviceMethod::CheckFormatSupport),
        91 => Device(DeviceMethod::CheckMultisampleQualityLevels),
        92 => Device(DeviceMethod::CheckCounterInfo),
        93 => Device(DeviceMethod::CheckCounter),
        94 => Device(DeviceMethod::GetCreationFlags),
        95 => special(OpenSharedResource, 4, HResult), // OpenSharedResource
        96 => special(SetTextFilterSize, 3, Void),     // SetTextFilterSize
        97 => special(GetTextFilterSize, 3, Void),     // GetTextFilterSize
        98 => special(CreateShaderResourceView1, 4, HResult),
        99 => special(CreateBlend1, 3, HResult),
        100 => Device(DeviceMethod::GetFeatureLevel),
        _ => return None,
    })
}
