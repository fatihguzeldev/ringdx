// R16.04. Run on an unobscured SDR desktop. Link -lgdi32 -luser32.
// Capture only the two known pixels in the trace, never save the desktop.
#include "guest_trace.h"
#include <d3d8.h>

static DWORD argb(COLORREF c)
{
    return D3DCOLOR_ARGB(255, GetRValue(c), GetGValue(c), GetBValue(c));
}

static BOOL painted(POINT a, POINT b, COLORREF inside, COLORREF outside)
{
    for (unsigned i = 0; i < 80; ++i)
    {
        HDC dc = GetDC(NULL);
        if (!dc)
            return FALSE;
        COLORREF p = GetPixel(dc, a.x, a.y), q = GetPixel(dc, b.x, b.y);
        ReleaseDC(NULL, dc);
        if (p == inside && q == outside)
            return TRUE;
        Sleep(20);
    }
    return FALSE;
}
static DWORD sample(const D3DLOCKED_RECT *pixels, POINT p)
{
    DWORD value;
    memcpy(&value, (const BYTE *)pixels->pBits + (size_t)p.y * pixels->Pitch + (size_t)p.x * 4, 4);
    return value;
}

int main(void)
{
    trace_start();
    SetProcessDPIAware();
    int result = 1;
    HRESULT hr;
    HMODULE module = LoadLibraryW(L"d3d8.dll");
    typedef IDirect3D8 *(WINAPI * Create8)(UINT);
    Create8 create = module ? (Create8)(void *)GetProcAddress(module, "Direct3DCreate8") : NULL;
    IDirect3D8 *api = create ? create(D3D_SDK_VERSION) : NULL;
    IDirect3DDevice8 *device = NULL;
    IDirect3DSurface8 *front = NULL;
    HWND main_window = NULL, neighbor = NULL;
    HBRUSH brush = NULL;
    BOOL locked = FALSE;
    D3DDISPLAYMODE mode;
    const COLORREF inside = RGB(32, 144, 208), outside = RGB(192, 48, 96);
    if (!api)
    {
        result = UNAVAILABLE;
        goto done;
    }
    CALL(IDirect3D8_GetAdapterDisplayMode(api, 0, &mode));
    if (mode.Width < 256 || mode.Height < 160 ||
        (mode.Format != D3DFMT_X8R8G8B8 && mode.Format != D3DFMT_A8R8G8B8))
    {
        printf("unsupported display mode %u x %u format=%u\n", mode.Width, mode.Height, mode.Format);
        result = UNAVAILABLE;
        goto done;
    }
    HINSTANCE instance = GetModuleHandleW(NULL);
    main_window =
        CreateWindowW(L"STATIC", L"", WS_POPUP | WS_VISIBLE, 48, 48, 64, 64, NULL, NULL, instance, NULL);
    neighbor =
        CreateWindowW(L"STATIC", L"", WS_POPUP | WS_VISIBLE, 144, 48, 64, 64, NULL, NULL, instance, NULL);
    CHECK(main_window && neighbor);
    UpdateWindow(main_window);
    UpdateWindow(neighbor);
    POINT a = {32, 32}, b = {32, 32};
    CHECK(ClientToScreen(main_window, &a) && ClientToScreen(neighbor, &b));
    CHECK(a.x >= 0 && b.x >= 0 && a.y >= 0 && b.y >= 0 && (UINT)a.x < mode.Width && (UINT)b.x < mode.Width &&
          (UINT)a.y < mode.Height && (UINT)b.y < mode.Height);
    D3DPRESENT_PARAMETERS pp = {.Windowed = TRUE,
                                .BackBufferWidth = 64,
                                .BackBufferHeight = 64,
                                .BackBufferFormat = mode.Format,
                                .BackBufferCount = 1,
                                .SwapEffect = D3DSWAPEFFECT_COPY,
                                .hDeviceWindow = main_window};
    CALL(IDirect3D8_CreateDevice(api, 0, D3DDEVTYPE_HAL, main_window, D3DCREATE_SOFTWARE_VERTEXPROCESSING,
                                 &pp, &device));
    CALL(IDirect3DDevice8_CreateImageSurface(device, mode.Width, mode.Height, D3DFMT_A8R8G8B8, &front));
    brush = CreateSolidBrush(outside);
    CHECK(brush);
    RECT area = {0, 0, 64, 64};
    HDC dc = GetDC(neighbor);
    CHECK(dc);
    int filled = FillRect(dc, &area, brush);
    ReleaseDC(neighbor, dc);
    CHECK(filled);
    GdiFlush();
    CALL(IDirect3DDevice8_Clear(device, 0, NULL, D3DCLEAR_TARGET, argb(inside), 1, 0));
    CALL(IDirect3DDevice8_Present(device, NULL, NULL, NULL, NULL));
    // Make the live back buffer disagree with both visible samples.
    CALL(IDirect3DDevice8_Clear(device, 0, NULL, D3DCLEAR_TARGET, 0xff08e020, 1, 0));
    if (!painted(a, b, inside, outside))
    {
        printf("visible control pixels unavailable\n");
        result = UNAVAILABLE;
        goto done;
    }
    CALL(IDirect3DDevice8_GetFrontBuffer(device, front));
    D3DLOCKED_RECT pixels;
    CALL(IDirect3DSurface8_LockRect(front, &pixels, NULL, D3DLOCK_READONLY));
    locked = TRUE;
    CHECK(pixels.pBits && pixels.Pitch > 0 && (UINT)pixels.Pitch >= mode.Width * 4);
    DWORD observed_a = sample(&pixels, a), observed_b = sample(&pixels, b);
    printf("ARGB client=%08lx desktop=%08lx pitch=%d expected=%08lx,%08lx\n", observed_a, observed_b,
           pixels.Pitch, argb(inside), argb(outside));
    CHECK(observed_a == argb(inside) && observed_b == argb(outside));
    locked = FALSE;
    CALL(IDirect3DSurface8_UnlockRect(front));
    result = 0;
done:
    if (locked)
        IDirect3DSurface8_UnlockRect(front);
    DROP(front);
    DROP(device);
    DROP(api);
    if (module)
        FreeLibrary(module);
    if (brush)
        DeleteObject(brush);
    if (neighbor)
        DestroyWindow(neighbor);
    if (main_window)
        DestroyWindow(main_window);
    return result;
}
