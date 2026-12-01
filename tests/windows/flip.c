#define COBJMACROS
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <ddraw.h>
#include <d3d.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

_Static_assert(sizeof(DDSURFACEDESC) == (sizeof(void *) == 4 ? 108 : 120), "legacy descriptor");
_Static_assert(sizeof(DDSURFACEDESC2) == (sizeof(void *) == 4 ? 124 : 136), "extended descriptor");
_Static_assert(offsetof(DDSURFACEDESC, ddpfPixelFormat) == (sizeof(void *) == 4 ? 72 : 80), "pixel format");
_Static_assert(offsetof(DDSURFACEDESC2, ddsCaps) == (sizeof(void *) == 4 ? 104 : 112), "caps");

#define CHECK(call) do { HRESULT result = (call); if (FAILED(result)) { \
    fprintf(stderr, "%s: %08lx\n", #call, (unsigned long)result); goto cleanup; } } while (0)

static HRESULT read_pixel(IDirectDrawSurface7 *surface, DWORD *rgb)
{
    DDSURFACEDESC2 info = {.dwSize = sizeof(info)};
    RECT rect = {32, 32, 33, 33};
    HRESULT hr = IDirectDrawSurface7_Lock(surface, &rect, &info, DDLOCK_WAIT | DDLOCK_READONLY, NULL);
    if (FAILED(hr)) return hr;
    DWORD color = 0;
    if (info.ddpfPixelFormat.dwRGBBitCount == 32) {
        memcpy(&color, info.lpSurface, sizeof(color));
    } else {
        IDirectDrawSurface7_Unlock(surface, &rect);
        return DDERR_INVALIDPIXELFORMAT;
    }
    *rgb = color & 0x00ffffffu;
    return IDirectDrawSurface7_Unlock(surface, &rect);
}

static HRESULT draw(IDirect3DDevice7 *device, DWORD color)
{
    D3DTLVERTEX v[3] = {0};
    v[1].sx = 128; v[2].sy = 128;
    for (size_t i = 0; i < 3; i++) {
        v[i].rhw = 1; v[i].color = color;
    }
    HRESULT hr = IDirect3DDevice7_BeginScene(device);
    if (FAILED(hr)) return hr;
    hr = IDirect3DDevice7_DrawPrimitive(device, D3DPT_TRIANGLELIST, D3DFVF_TLVERTEX, v, 3, 0);
    HRESULT end = IDirect3DDevice7_EndScene(device);
    return FAILED(hr) ? hr : end;
}

int main(void)
{
    IDirectDraw7 *dd = NULL;
    IDirectDrawSurface7 *front = NULL, *back = NULL;
    IDirect3D7 *d3d = NULL;
    IDirect3DDevice7 *device = NULL;
    int status = 1;
    HWND window = CreateWindowW(L"STATIC", L"RingDX native flip fixture", WS_POPUP | WS_VISIBLE,
                                0, 0, 640, 480, NULL, NULL, GetModuleHandleW(NULL), NULL);
    if (!window) return 1;
    CHECK(DirectDrawCreateEx(NULL, (void **)&dd, &IID_IDirectDraw7, NULL));
    CHECK(IDirectDraw7_SetCooperativeLevel(dd, window, DDSCL_EXCLUSIVE | DDSCL_FULLSCREEN));
    CHECK(IDirectDraw7_SetDisplayMode(dd, 640, 480, 32, 0, 0));
    DDSURFACEDESC2 desc = {.dwSize = sizeof(desc), .dwFlags = DDSD_CAPS | DDSD_BACKBUFFERCOUNT};
    desc.ddsCaps.dwCaps = DDSCAPS_PRIMARYSURFACE | DDSCAPS_FLIP | DDSCAPS_COMPLEX | DDSCAPS_3DDEVICE;
    desc.dwBackBufferCount = 1;
    CHECK(IDirectDraw7_CreateSurface(dd, &desc, &front, NULL));
    DDSCAPS2 caps = {.dwCaps = DDSCAPS_BACKBUFFER};
    CHECK(IDirectDrawSurface7_GetAttachedSurface(front, &caps, &back));
    CHECK(IDirectDraw7_QueryInterface(dd, &IID_IDirect3D7, (void **)&d3d));
    CHECK(IDirect3D7_CreateDevice(d3d, &IID_IDirect3DHALDevice, back, &device));
    D3DVIEWPORT7 viewport = {0, 0, 640, 480, 0, 1};
    CHECK(IDirect3DDevice7_SetViewport(device, &viewport));
    CHECK(IDirect3DDevice7_SetRenderState(device, D3DRENDERSTATE_CULLMODE, D3DCULL_NONE));
    CHECK(IDirect3DDevice7_SetRenderState(device, D3DRENDERSTATE_LIGHTING, FALSE));
    CHECK(IDirect3DDevice7_SetRenderState(device, D3DRENDERSTATE_ZENABLE, FALSE));

    // Initialize both physical allocations, then keep the original target bound.
    DDBLTFX fill = {.dwSize = sizeof(fill), .dwFillColor = 0};
    CHECK(IDirectDrawSurface7_Blt(front, NULL, NULL, NULL, DDBLT_COLORFILL | DDBLT_WAIT, &fill));
    CHECK(IDirectDrawSurface7_Blt(back, NULL, NULL, NULL, DDBLT_COLORFILL | DDBLT_WAIT, &fill));
    const DWORD colors[] = {0xffff0000, 0xff00ff00};
    DWORD previous = 0;
    for (size_t frame = 0; frame < 2; frame++) {
        CHECK(draw(device, colors[frame]));
        CHECK(IDirectDrawSurface7_Flip(front, NULL, DDFLIP_WAIT));
        DWORD front_rgb, back_rgb;
        CHECK(read_pixel(front, &front_rgb));
        CHECK(read_pixel(back, &back_rgb));
        printf("frame=%zu front=%06lx back=%06lx\n", frame+1, front_rgb, back_rgb);
        if (front_rgb != (colors[frame] & 0xffffff) || back_rgb != previous) goto cleanup;
        previous = front_rgb;
    }
    status = 0;
cleanup:
    if (device) IDirect3DDevice7_Release(device);
    if (d3d) IDirect3D7_Release(d3d);
    if (back) IDirectDrawSurface7_Release(back);
    if (front) IDirectDrawSurface7_Release(front);
    if (dd) {
        IDirectDraw7_RestoreDisplayMode(dd);
        IDirectDraw7_SetCooperativeLevel(dd, window, DDSCL_NORMAL);
        IDirectDraw7_Release(dd);
    }
    DestroyWindow(window);
    return status;
}
