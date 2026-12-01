#define COBJMACROS
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <ddraw.h>
#include <d3d.h>
#include <stdio.h>
#include <string.h>

#define CHECK(call) do { HRESULT hr_ = (call); if (FAILED(hr_)) { \
    fprintf(stderr, "%s: %08lx\n", #call, (unsigned long)hr_); goto done; } } while (0)

int main(void)
{
    IDirectDraw7 *dd = NULL;
    IDirect3D7 *d3d = NULL;
    IDirect3DDevice7 *device = NULL;
    IDirectDrawSurface7 *target = NULL, *texture = NULL;
    HRESULT hr;
    int status = 1;
    HWND window = CreateWindowW(L"STATIC", L"RingDX filtered key", WS_POPUP,
        0, 0, 16, 16, NULL, NULL, GetModuleHandleW(NULL), NULL);
    if (!window) return 1;
    CHECK(DirectDrawCreateEx(NULL, (void **)&dd, &IID_IDirectDraw7, NULL));
    CHECK(IDirectDraw7_SetCooperativeLevel(dd, window, DDSCL_NORMAL));
    DDSURFACEDESC2 desc = {.dwSize = sizeof(desc),
        .dwFlags = DDSD_CAPS | DDSD_WIDTH | DDSD_HEIGHT | DDSD_PIXELFORMAT,
        .dwWidth = 16, .dwHeight = 16,
        .ddsCaps = {.dwCaps = DDSCAPS_OFFSCREENPLAIN | DDSCAPS_3DDEVICE},
        .ddpfPixelFormat = {.dwSize = sizeof(DDPIXELFORMAT), .dwFlags = DDPF_RGB,
            .dwRGBBitCount = 32, .dwRBitMask = 0xff0000, .dwGBitMask = 0xff00, .dwBBitMask = 0xff}};
    CHECK(IDirectDraw7_CreateSurface(dd, &desc, &target, NULL));
    CHECK(IDirectDraw7_QueryInterface(dd, &IID_IDirect3D7, (void **)&d3d));
    hr = IDirect3D7_CreateDevice(d3d, &IID_IDirect3DHALDevice, target, &device);
    if (FAILED(hr)) {
        fprintf(stderr, "D3D7 HAL unavailable: %08lx\n", (unsigned long)hr);
        status = 77; goto done;
    }
    desc.dwWidth = desc.dwHeight = 2;
    desc.ddsCaps.dwCaps = DDSCAPS_TEXTURE;
    desc.ddsCaps.dwCaps2 = DDSCAPS2_TEXTUREMANAGE;
    desc.dwFlags |= DDSD_CKSRCBLT;
    desc.ddckCKSrcBlt = (DDCOLORKEY){0, 0};
    CHECK(IDirectDraw7_CreateSurface(dd, &desc, &texture, NULL));
    DDSURFACEDESC2 lock = {.dwSize = sizeof(lock)};
    CHECK(IDirectDrawSurface7_Lock(texture, NULL, &lock, DDLOCK_WAIT | DDLOCK_WRITEONLY, NULL));
    const DWORD texels[2][2] = {{0, 0xff00}, {0xff00, 0xff00}};
    for (unsigned y = 0; y < 2; ++y)
        memcpy((BYTE *)lock.lpSurface + y * lock.lPitch, texels[y], sizeof(texels[y]));
    CHECK(IDirectDrawSurface7_Unlock(texture, NULL));
    D3DVIEWPORT7 viewport = {0, 0, 16, 16, 0, 1};
    CHECK(IDirect3DDevice7_SetViewport(device, &viewport));
    CHECK(IDirect3DDevice7_SetTexture(device, 0, texture));
    CHECK(IDirect3DDevice7_SetTextureStageState(device, 0, D3DTSS_COLOROP, D3DTOP_SELECTARG1));
    CHECK(IDirect3DDevice7_SetTextureStageState(device, 0, D3DTSS_COLORARG1, D3DTA_TEXTURE));
    CHECK(IDirect3DDevice7_SetTextureStageState(device, 0, D3DTSS_MAGFILTER, D3DTFG_LINEAR));
    CHECK(IDirect3DDevice7_SetTextureStageState(device, 0, D3DTSS_MINFILTER, D3DTFN_LINEAR));
    CHECK(IDirect3DDevice7_SetRenderState(device, D3DRENDERSTATE_COLORKEYENABLE, TRUE));
    CHECK(IDirect3DDevice7_SetRenderState(device, D3DRENDERSTATE_COLORKEYBLENDENABLE, FALSE));
    CHECK(IDirect3DDevice7_SetRenderState(device, D3DRENDERSTATE_ALPHATESTENABLE, FALSE));
    CHECK(IDirect3DDevice7_SetRenderState(device, D3DRENDERSTATE_ALPHABLENDENABLE, FALSE));
    CHECK(IDirect3DDevice7_SetRenderState(device, D3DRENDERSTATE_ZENABLE, FALSE));
    DWORD passes = 0;
    hr = IDirect3DDevice7_ValidateDevice(device, &passes);
    if (FAILED(hr)) {
        fprintf(stderr, "filtered key unavailable: %08lx\n", (unsigned long)hr);
        status = 77; goto done;
    }
    CHECK(IDirect3DDevice7_Clear(device, 0, NULL, D3DCLEAR_TARGET, 0xff0000ff, 1, 0));
    const float uv[] = {.25f, .5f, .734375f, .748046875f, .75f};
    D3DTLVERTEX points[5] = {0};
    for (unsigned i = 0; i < 5; ++i) {
        points[i].sx = (float)(i + 1); points[i].sy = 2; points[i].sz = .5f;
        points[i].rhw = 1; points[i].color = 0xffffffff; points[i].tu = points[i].tv = uv[i];
    }
    CHECK(IDirect3DDevice7_BeginScene(device));
    hr = IDirect3DDevice7_DrawPrimitive(device, D3DPT_POINTLIST, D3DFVF_TLVERTEX, points, 5, 0);
    CHECK(IDirect3DDevice7_EndScene(device));
    CHECK(hr);
    CHECK(IDirectDrawSurface7_Lock(target, NULL, &lock, DDLOCK_WAIT | DDLOCK_READONLY, NULL));
    DWORD pixels[5];
    memcpy(pixels, (BYTE *)lock.lpSurface + 2 * lock.lPitch + 4, sizeof(pixels));
    CHECK(IDirectDrawSurface7_Unlock(target, NULL));
    for (unsigned i = 0; i < 5; ++i) {
        pixels[i] &= 0xffffff;
        printf("u=v=%.9g rgb=%06lx\n", uv[i], pixels[i]);
    }
    // The endpoints are unambiguous. Record mixed footprints to identify the driver's rule.
    status = !(pixels[0] == 0xff && pixels[4] == 0xff00);
done:
    if (device) IDirect3DDevice7_Release(device);
    if (texture) IDirectDrawSurface7_Release(texture);
    if (target) IDirectDrawSurface7_Release(target);
    if (d3d) IDirect3D7_Release(d3d);
    if (dd) IDirectDraw7_Release(dd);
    DestroyWindow(window);
    return status;
}
