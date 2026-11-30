use crate::graphics::Graphics;

use super::{D3d9ExRequest, D3d9Request, Error, Pool, Request, Response, Result, Session};

impl Session {
    pub fn with_occlusion_color_targets(limit: u32) -> Self {
        Self::with_query_capabilities(limit, None)
    }

    pub fn with_query_capabilities(limit: u32, timestamp_frequency: Option<u64>) -> Self {
        Self {
            queries: super::query::QueryStore::with_timestamps(timestamp_frequency),
            occlusion_color_targets: Some(limit.min(super::device::TARGETS as u32)),
            ..Self::default()
        }
    }

    pub(super) fn occlusion_color_targets(&self) -> u32 {
        self.occlusion_color_targets
            .unwrap_or(super::device::TARGETS as u32)
    }

    /// Keep the API's metadata and reference operations usable after physical device removal.
    pub fn call_after_backend_loss(
        &mut self,
        graphics: &mut Graphics,
        request: Request,
    ) -> Result<Response> {
        self.call_after_backend_loss_on_thread(graphics, 0, request)
    }

    pub fn call_after_backend_loss_on_thread(
        &mut self,
        graphics: &mut Graphics,
        caller_thread: u32,
        request: Request,
    ) -> Result<Response> {
        if self.domain.is_some_and(|owner| owner != graphics.domain()) {
            return Err(Error::INVALID_CALL);
        }
        self.backend_lost();
        match &request {
            Request::CreateImage { device, .. }
            | Request::CreateBuffer { device, .. }
            | Request::SurfaceLevel { device, .. }
            | Request::DescribeImage { device, .. }
            | Request::Texture { device, .. }
            | Request::LockBuffer { device, .. }
            | Request::UnlockBuffer { device, .. }
            | Request::CopyImage { device, .. }
            | Request::LockImage { device, .. }
            | Request::UnlockImage { device, .. }
                if self.device(*device)?.version == super::Version::D3d9 =>
            {
                self.call_on_thread(graphics, caller_thread, request)
            }
            Request::AddRef { .. }
            | Request::Release { .. }
            | Request::Adapter { .. }
            | Request::GetCreationParameters { .. }
            | Request::AdapterCount { .. }
            | Request::AdapterMode { .. }
            | Request::Caps { .. }
            | Request::CheckDeviceMultisampleType { .. }
            | Request::CheckFormat { .. }
            | Request::DeviceStatus { .. }
            | Request::D3d9 {
                request:
                    D3d9Request::TestCooperativeLevel { .. }
                    | D3d9Request::GetQueryDevice { .. }
                    | D3d9Request::GetQueryKind { .. }
                    | D3d9Request::GetQueryDataSize { .. }
                    | D3d9Request::RetainQuery { .. }
                    | D3d9Request::ReleaseQuery { .. },
            }
            | Request::D3d9Ex {
                request:
                    D3d9ExRequest::QueryInterface { .. }
                    | D3d9ExRequest::GetSwapChain { .. }
                    | D3d9ExRequest::CheckDeviceState { .. }
                    | D3d9ExRequest::GetLastPresentCount { .. }
                    | D3d9ExRequest::GetPresentStats { .. }
                    | D3d9ExRequest::CloseSharedHandle { .. }
                    | D3d9ExRequest::ReadSystemMemoryLease { .. }
                    | D3d9ExRequest::WriteSystemMemoryLease { .. }
                    | D3d9ExRequest::CloseSystemMemoryLease { .. },
            } => self.call_on_thread(graphics, caller_thread, request),
            Request::UnlockImage { device, image, .. }
                if self.resource(*image, *device)?.pool == Pool::SystemMem =>
            {
                self.call_on_thread(graphics, caller_thread, request)
            }
            _ => Err(if self.targets_extended_device(&request)? {
                Error::DEVICE_REMOVED
            } else {
                Error::DEVICE_LOST
            }),
        }
    }

    fn targets_extended_device(&self, request: &Request) -> Result<bool> {
        use Request as Q;
        let device = match request {
            Q::D3d9Ex { .. } => return Ok(true),
            Q::Direct3dCreate8 { .. } | Q::Direct3dCreate9 { .. } | Q::Direct3dCreate9Ex { .. } => {
                return Ok(false);
            }
            Q::CreateFactory { version } => return Ok(version.is_ex()),
            Q::CreateDevice { factory, .. } => return Ok(self.factory_version(*factory)?.is_ex()),
            Q::D3d9 { request } => {
                use D3d9Request as Nine;
                match request {
                    Nine::CreateDepthStencilSurface { device, .. }
                    | Nine::ProcessVertices { device, .. }
                    | Nine::CreateVertexBuffer { device, .. }
                    | Nine::TestCooperativeLevel { device }
                    | Nine::UpdateSurface { device, .. }
                    | Nine::StretchRect { device, .. }
                    | Nine::ColorFill { device, .. }
                    | Nine::GetRenderTargetData { device, .. }
                    | Nine::GetFrontBufferData { device, .. }
                    | Nine::SetStreamSourceFreq { device, .. }
                    | Nine::GetStreamSourceFreq { device, .. }
                    | Nine::CheckQuerySupport { device, .. }
                    | Nine::CreateQuery { device, .. } => *device,
                    Nine::GetQueryKind { query }
                    | Nine::GetQueryDevice { query }
                    | Nine::GetQueryDataSize { query }
                    | Nine::IssueQuery { query, .. }
                    | Nine::GetQueryData { query, .. }
                    | Nine::RetainQuery { query }
                    | Nine::ReleaseQuery { query } => self.queries.query(*query)?.owner,
                }
            }
            Q::GetSoftwareVertexProcessing { device }
            | Q::SetSoftwareVertexProcessing { device, .. }
            | Q::GetCreationParameters { device }
            | Q::SetPaletteEntries { device, .. }
            | Q::GetPaletteEntries { device, .. }
            | Q::SetCurrentTexturePalette { device, .. }
            | Q::GetCurrentTexturePalette { device }
            | Q::SetGammaRamp { device, .. }
            | Q::GetGammaRamp { device, .. }
            | Q::DeviceStatus { device }
            | Q::SetDeviceStatus { device, .. }
            | Q::Texture { device, .. }
            | Q::CreateImage { device, .. }
            | Q::SurfaceLevel { device, .. }
            | Q::DescribeImage { device, .. }
            | Q::CreateBuffer { device, .. }
            | Q::LockBuffer { device, .. }
            | Q::UnlockBuffer { device, .. }
            | Q::LockImage { device, .. }
            | Q::UnlockImage { device, .. }
            | Q::CopyImage { device, .. }
            | Q::UpdateTexture { device, .. }
            | Q::AvailableTextureMemory { device }
            | Q::EvictManaged { device }
            | Q::BeginScene { device }
            | Q::EndScene { device }
            | Q::Clear { device, .. }
            | Q::Draw { device, .. }
            | Q::DrawIndexed { device, .. }
            | Q::DrawRectPatch { device, .. }
            | Q::DrawTriPatch { device, .. }
            | Q::DeletePatch { device, .. }
            | Q::DrawUp { device, .. }
            | Q::DrawIndexedUp { device, .. }
            | Q::SetStreamSource { device, .. }
            | Q::GetStreamSource { device, .. }
            | Q::SetIndices { device, .. }
            | Q::GetIndices { device }
            | Q::SetTexture { device, .. }
            | Q::GetTexture { device, .. }
            | Q::SetTextureStageState { device, .. }
            | Q::GetTextureStageState { device, .. }
            | Q::SetSamplerState { device, .. }
            | Q::GetSamplerState { device, .. }
            | Q::SetRenderTarget { device, .. }
            | Q::GetRenderTarget { device, .. }
            | Q::SetDepthStencil { device, .. }
            | Q::GetDepthStencil { device }
            | Q::SetViewport { device, .. }
            | Q::GetViewport { device }
            | Q::ValidateDevice { device }
            | Q::SetClipPlane { device, .. }
            | Q::GetClipPlane { device, .. }
            | Q::SetMaterial { device, .. }
            | Q::GetMaterial { device, .. }
            | Q::SetLight { device, .. }
            | Q::GetLight { device, .. }
            | Q::LightEnable { device, .. }
            | Q::GetLightEnable { device, .. }
            | Q::SetTransform { device, .. }
            | Q::GetTransform { device, .. }
            | Q::MultiplyTransform { device, .. }
            | Q::SetScissor { device, .. }
            | Q::GetScissor { device }
            | Q::SetRenderState { device, .. }
            | Q::GetRenderState { device, .. }
            | Q::CreateDeclaration { device, .. }
            | Q::SetDeclaration { device, .. }
            | Q::GetDeclaration { device }
            | Q::SetFvf { device, .. }
            | Q::GetFvf { device }
            | Q::CreateShader { device, .. }
            | Q::SetShader { device, .. }
            | Q::GetShader { device, .. }
            | Q::GetShaderBytes { device, .. }
            | Q::GetDeclarationBytes { device, .. }
            | Q::SetConstants { device, .. }
            | Q::GetConstants { device, .. }
            | Q::BeginStateBlock { device }
            | Q::EndStateBlock { device }
            | Q::CreateStateBlock { device, .. }
            | Q::RecaptureState { device, .. }
            | Q::CaptureState { device }
            | Q::ApplyState { device, .. }
            | Q::BackBuffer { device, .. }
            | Q::CreateAdditionalSwapChain { device, .. }
            | Q::Present { device, .. }
            | Q::PresentCount { device }
            | Q::Reset { device, .. }
            | Q::RasterStatus { device, .. } => *device,
            Q::AddRef { .. }
            | Q::Release { .. }
            | Q::Adapter { .. }
            | Q::AdapterCount { .. }
            | Q::AdapterMode { .. }
            | Q::Caps { .. }
            | Q::CheckDeviceMultisampleType { .. }
            | Q::CheckFormat { .. }
            | Q::D3d8 { .. } => return Ok(false),
        };
        Ok(self.device(device)?.version.is_ex())
    }
}
