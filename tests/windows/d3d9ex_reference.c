// Build on Windows with cl d3d9ex_reference.c user32.lib d3d9.lib dxguid.lib
// or with MinGW using -ld3d9 -ldxguid -luser32. Run on an interactive WDDM desktop.
#define COBJMACROS
#include <windows.h>
#include <d3d9.h>
#include <stdio.h>
#include <string.h>

#ifndef D3DPRESENT_FORCEIMMEDIATE
#define D3DPRESENT_FORCEIMMEDIATE 0x100
#endif

#define REQUIRE(expr) do { if (!(expr)) { fprintf(stderr, "line %d: %s\n", __LINE__, #expr); return 1; } } while (0)
#define OK(expr) do { HRESULT result = (expr); if (result != D3D_OK) { fprintf(stderr, "line %d: %s returned %08lx\n", __LINE__, #expr, (unsigned long)result); return 1; } } while (0)

static int shared_surface(IDirect3DDevice9Ex *writer, IDirect3DDevice9Ex *reader) {
    HANDLE token = NULL;
    IDirect3DSurface9 *original = NULL, *opened = NULL, *readback = NULL;
    OK(IDirect3DDevice9Ex_CreateRenderTarget(writer, 16, 16, D3DFMT_A8R8G8B8,
        D3DMULTISAMPLE_NONE, 0, FALSE, &original, &token));
    REQUIRE(token != NULL);
    HRESULT mismatch = IDirect3DDevice9Ex_CreateRenderTarget(reader, 17, 16, D3DFMT_A8R8G8B8,
        D3DMULTISAMPLE_NONE, 0, FALSE, &opened, &token);
    REQUIRE(mismatch == D3DERR_INVALIDCALL);
    HANDLE foreign = CreateEventW(NULL, FALSE, FALSE, NULL);
    REQUIRE(foreign != NULL);
    HRESULT wrong = IDirect3DDevice9Ex_CreateRenderTarget(reader, 16, 16, D3DFMT_A8R8G8B8,
        D3DMULTISAMPLE_NONE, 0, FALSE, &opened, &foreign);
    CloseHandle(foreign);
    REQUIRE(wrong == D3DERR_INVALIDCALL);
    HRESULT format_mismatch = IDirect3DDevice9Ex_CreateRenderTarget(reader, 16, 16, D3DFMT_R5G6B5,
        D3DMULTISAMPLE_NONE, 0, FALSE, &opened, &token);
    REQUIRE(FAILED(format_mismatch));
    OK(IDirect3DDevice9Ex_CreateRenderTarget(reader, 16, 16, D3DFMT_A8R8G8B8,
        D3DMULTISAMPLE_NONE, 0, FALSE, &opened, &token));
    OK(IDirect3DDevice9Ex_ColorFill(writer, original, NULL, 0xff112233));
    IDirect3DQuery9 *event = NULL;
    OK(IDirect3DDevice9Ex_CreateQuery(writer, D3DQUERYTYPE_EVENT, &event));
    OK(IDirect3DQuery9_Issue(event, D3DISSUE_END));
    HRESULT ready;
    DWORD start = GetTickCount();
    while ((ready = IDirect3DQuery9_GetData(event, NULL, 0, D3DGETDATA_FLUSH)) == S_FALSE &&
           GetTickCount() - start < 10000) Sleep(1);
    OK(ready);
    IDirect3DQuery9_Release(event);
    IDirect3DSurface9_Release(original);
    OK(IDirect3DDevice9Ex_CreateOffscreenPlainSurface(reader, 16, 16, D3DFMT_A8R8G8B8,
        D3DPOOL_SYSTEMMEM, &readback, NULL));
    OK(IDirect3DDevice9Ex_GetRenderTargetData(reader, opened, readback));
    D3DLOCKED_RECT lock;
    OK(IDirect3DSurface9_LockRect(readback, &lock, NULL, D3DLOCK_READONLY));
    DWORD color;
    memcpy(&color, lock.pBits, sizeof(color));
    REQUIRE(color == 0xff112233);
    OK(IDirect3DSurface9_UnlockRect(readback));
    IDirect3DSurface9_Release(readback);
    IDirect3DSurface9_Release(opened);
    printf("shared-mismatch=%08lx surviving-pixel=%08lx\n", (unsigned long)mismatch, (unsigned long)color);
    return 0;
}

static int monochrome(IDirect3D9Ex *factory, IDirect3DDevice9Ex *device, D3DFORMAT desktop) {
    HRESULT caps = IDirect3D9Ex_CheckDeviceFormat(factory, 0, D3DDEVTYPE_HAL, desktop,
        D3DUSAGE_TEXTAPI, D3DRTYPE_TEXTURE, D3DFMT_A1);
    if (caps == D3DERR_NOTAVAILABLE) { puts("A1 capability unavailable on reference adapter"); return 0; }
    OK(caps);
    IDirect3DTexture9 *atlas = NULL, *staging = NULL, *output = NULL;
    OK(IDirect3DDevice9Ex_CreateTexture(device, 64, 16, 1, D3DUSAGE_TEXTAPI, D3DFMT_A1, D3DPOOL_DEFAULT, &atlas, NULL));
    OK(IDirect3DDevice9Ex_CreateTexture(device, 64, 16, 1, 0, D3DFMT_A1, D3DPOOL_SYSTEMMEM, &staging, NULL));
    OK(IDirect3DDevice9Ex_CreateTexture(device, 64, 16, 1, 0, D3DFMT_A1, D3DPOOL_SYSTEMMEM, &output, NULL));
    D3DLOCKED_RECT lock;
    OK(IDirect3DTexture9_LockRect(staging, 0, &lock, NULL, 0));
    memset(lock.pBits, 0, 16 * lock.Pitch);
    ((BYTE *)lock.pBits)[0] = 0xb2;
    ((BYTE *)lock.pBits)[lock.Pitch] = 0x49;
    OK(IDirect3DTexture9_UnlockRect(staging, 0));
    OK(IDirect3DDevice9Ex_UpdateTexture(device, (IDirect3DBaseTexture9 *)staging, (IDirect3DBaseTexture9 *)atlas));
    OK(IDirect3DTexture9_LockRect(output, 0, &lock, NULL, 0));
    memset(lock.pBits, 0, 16 * lock.Pitch);
    OK(IDirect3DTexture9_UnlockRect(output, 0));
    IDirect3DSurface9 *src = NULL, *dst = NULL;
    OK(IDirect3DTexture9_GetSurfaceLevel(atlas, 0, &src));
    OK(IDirect3DTexture9_GetSurfaceLevel(output, 0, &dst));
    const WORD glyphs[2][4] = {{0, 0, 8, 1}, {0, 1, 8, 1}};
    const WORD destinations[2][4] = {{0, 0, 0, 0}, {1, 0, 2, 0}};
    IDirect3DVertexBuffer9 *g = NULL, *d = NULL;
    OK(IDirect3DDevice9Ex_CreateVertexBuffer(device, sizeof glyphs, D3DUSAGE_TEXTAPI, 0, D3DPOOL_DEFAULT, &g, NULL));
    OK(IDirect3DDevice9Ex_CreateVertexBuffer(device, sizeof destinations, D3DUSAGE_TEXTAPI, 0, D3DPOOL_DEFAULT, &d, NULL));
    void *bytes;
    OK(IDirect3DVertexBuffer9_Lock(g, 0, 0, &bytes, 0));
    memcpy(bytes, glyphs, sizeof glyphs);
    OK(IDirect3DVertexBuffer9_Unlock(g));
    OK(IDirect3DVertexBuffer9_Lock(d, 0, 0, &bytes, 0));
    memcpy(bytes, destinations, sizeof destinations);
    OK(IDirect3DVertexBuffer9_Unlock(d));
    OK(IDirect3DDevice9Ex_SetConvolutionMonoKernel(device, 3, 1, NULL, NULL));
    OK(IDirect3DDevice9Ex_ComposeRects(device, src, dst, g, 2, d, D3DCOMPOSERECTS_COPY, -1, 0));
    OK(IDirect3DTexture9_LockRect(output, 0, &lock, NULL, D3DLOCK_READONLY));
    BYTE *out = lock.pBits;
    printf("A1-clipped-overlap=%02x%02x\n", out[0], out[1]);
    REQUIRE(out[0] == 0x24 && out[1] == 0x80);
    OK(IDirect3DTexture9_UnlockRect(output, 0));
    IDirect3DVertexBuffer9_Release(d); IDirect3DVertexBuffer9_Release(g);
    IDirect3DSurface9_Release(dst); IDirect3DSurface9_Release(src);
    IDirect3DTexture9_Release(output); IDirect3DTexture9_Release(staging); IDirect3DTexture9_Release(atlas);
    return 0;
}

static void pump_messages(void) {
    MSG message;
    while (PeekMessageW(&message, NULL, 0, 0, PM_REMOVE)) {
        TranslateMessage(&message);
        DispatchMessageW(&message);
    }
}

static int window_transitions(IDirect3DDevice9Ex *device, HWND hwnd, D3DPRESENT_PARAMETERS pp, D3DDISPLAYMODEEX desktop) {
    D3DDISPLAYMODEEX active = {0}; active.Size = sizeof(active);
    OK(IDirect3DDevice9Ex_GetDisplayModeEx(device, 0, &active, NULL));
    REQUIRE(active.Width == desktop.Width && active.Height == desktop.Height);
    unsigned busy = 0, accepted = 0;
    for (unsigned i = 0; i < 256; ++i) {
        HRESULT hr = IDirect3DDevice9Ex_PresentEx(device, NULL, NULL, NULL, NULL, D3DPRESENT_DONOTWAIT);
        if (hr == D3DERR_WASSTILLDRAWING) ++busy;
        else if (hr == D3D_OK) ++accepted;
        else REQUIRE(hr == S_PRESENT_OCCLUDED || hr == S_PRESENT_MODE_CHANGED);
    }
    printf("nonblocking-accepted=%u nonblocking-busy=%u\n", accepted, busy);
    ShowWindow(hwnd, SW_MINIMIZE);
    pump_messages();
    HRESULT minimized = IDirect3DDevice9Ex_CheckDeviceState(device, hwnd);
    REQUIRE(minimized == D3D_OK || minimized == S_PRESENT_OCCLUDED || minimized == S_PRESENT_MODE_CHANGED);
    OK(IDirect3DDevice9Ex_TestCooperativeLevel(device));
    ShowWindow(hwnd, SW_RESTORE);
    pump_messages();
    IDirect3DSurface9 *keep = NULL;
    OK(IDirect3DDevice9Ex_CreateRenderTarget(device, 8, 8, D3DFMT_A8R8G8B8,
        D3DMULTISAMPLE_NONE, 0, FALSE, &keep, NULL));
    OK(IDirect3DDevice9Ex_ColorFill(device, keep, NULL, 0xff10cc20));
    pp.BackBufferWidth += 32;
    pp.BackBufferHeight += 32;
    OK(IDirect3DDevice9Ex_ResetEx(device, &pp, NULL));
    IDirect3DSurface9 *back = NULL, *staging = NULL;
    D3DSURFACE_DESC desc;
    OK(IDirect3DDevice9Ex_GetBackBuffer(device, 0, 0, D3DBACKBUFFER_TYPE_MONO, &back));
    OK(IDirect3DSurface9_GetDesc(back, &desc));
    REQUIRE(desc.Width == pp.BackBufferWidth && desc.Height == pp.BackBufferHeight);
    OK(IDirect3DDevice9Ex_CreateOffscreenPlainSurface(device, 8, 8, D3DFMT_A8R8G8B8,
        D3DPOOL_SYSTEMMEM, &staging, NULL));
    OK(IDirect3DDevice9Ex_GetRenderTargetData(device, keep, staging));
    D3DLOCKED_RECT lock;
    OK(IDirect3DSurface9_LockRect(staging, &lock, NULL, D3DLOCK_READONLY));
    DWORD pixel;
    memcpy(&pixel, lock.pBits, sizeof pixel);
    REQUIRE(pixel == 0xff10cc20);
    OK(IDirect3DSurface9_UnlockRect(staging));
    IDirect3DSurface9_Release(keep); IDirect3DSurface9_Release(back); IDirect3DSurface9_Release(staging);
    printf("minimized-state=%08lx reset-backbuffer=%ux%u retained-pixel=%08lx\n",
        (unsigned long)minimized, desc.Width, desc.Height, (unsigned long)pixel);
    return 0;
}

// Observe externally occurring mode changes and device interruptions on an interactive reference run.
static int observe_states(IDirect3DDevice9Ex *device, HWND hwnd, D3DPRESENT_PARAMETERS pp) {
    const DWORD start = GetTickCount();
    HRESULT previous = E_PENDING;
    while (GetTickCount() - start < 30000) {
        pump_messages();
        HRESULT state = IDirect3DDevice9Ex_CheckDeviceState(device, hwnd);
        if (state != previous) {
            HRESULT cooperative = IDirect3DDevice9Ex_TestCooperativeLevel(device);
            printf("observed-state=%08lx cooperative=%08lx\n", (unsigned long)state, (unsigned long)cooperative);
            REQUIRE(cooperative == D3D_OK);
            if (state == D3DERR_DEVICEHUNG) {
                HRESULT reset = IDirect3DDevice9Ex_ResetEx(device, &pp, NULL);
                printf("hung-reset=%08lx\n", (unsigned long)reset);
            } else if (state == D3DERR_DEVICEREMOVED) {
                REQUIRE(FAILED(IDirect3DDevice9Ex_ResetEx(device, &pp, NULL)));
                return 0;
            } else REQUIRE(SUCCEEDED(state) || state == D3DERR_DEVICELOST);
            previous = state;
        }
        Sleep(25);
    }
    return 0;
}

int main(int argc, char **argv) {
    HWND hwnd = CreateWindowA("STATIC", "RingDX native Direct3D 9Ex reference", WS_OVERLAPPEDWINDOW,
        CW_USEDEFAULT, CW_USEDEFAULT, 320, 240, NULL, NULL, GetModuleHandle(NULL), NULL);
    REQUIRE(hwnd != NULL);
    ShowWindow(hwnd, SW_SHOWNORMAL); UpdateWindow(hwnd);
    IDirect3D9Ex *factory = NULL;
    OK(Direct3DCreate9Ex(D3D_SDK_VERSION, &factory));
    IDirect3D9 *base = Direct3DCreate9(D3D_SDK_VERSION);
    REQUIRE(base != NULL);
    IDirect3D9Ex *ex = NULL;
    REQUIRE(IDirect3D9_QueryInterface(base, &IID_IDirect3D9Ex, (void **)&ex) == E_NOINTERFACE);
    OK(IDirect3D9Ex_QueryInterface(factory, &IID_IDirect3D9Ex, (void **)&ex));
    REQUIRE(ex == factory); IDirect3D9Ex_Release(ex); IDirect3D9_Release(base);
    D3DDISPLAYMODEEX mode = {0}; mode.Size = sizeof mode;
    D3DDISPLAYROTATION rotation;
    OK(IDirect3D9Ex_GetAdapterDisplayModeEx(factory, 0, &mode, &rotation));
    LUID first, again;
    OK(IDirect3D9Ex_GetAdapterLUID(factory, 0, &first)); OK(IDirect3D9Ex_GetAdapterLUID(factory, 0, &again));
    REQUIRE(!memcmp(&first, &again, sizeof first));
    D3DPRESENT_PARAMETERS pp = {0};
    pp.Windowed = TRUE; pp.hDeviceWindow = hwnd; pp.BackBufferWidth = 128; pp.BackBufferHeight = 128;
    pp.BackBufferFormat = D3DFMT_X8R8G8B8; pp.BackBufferCount = 2; pp.SwapEffect = D3DSWAPEFFECT_FLIPEX;
    pp.PresentationInterval = D3DPRESENT_INTERVAL_ONE;
    IDirect3DDevice9Ex *device = NULL, *reader = NULL;
    OK(IDirect3D9Ex_CreateDeviceEx(factory, 0, D3DDEVTYPE_HAL, hwnd, D3DCREATE_HARDWARE_VERTEXPROCESSING | D3DCREATE_ENABLE_PRESENTSTATS, &pp, NULL, &device));
    D3DPRESENT_PARAMETERS reader_pp = pp; reader_pp.SwapEffect = D3DSWAPEFFECT_DISCARD; reader_pp.BackBufferCount = 1;
    OK(IDirect3D9Ex_CreateDeviceEx(factory, 0, D3DDEVTYPE_HAL, hwnd, D3DCREATE_HARDWARE_VERTEXPROCESSING, &reader_pp, NULL, &reader));
    OK(IDirect3DDevice9Ex_SetGPUThreadPriority(device, 2));
    INT priority = 0; OK(IDirect3DDevice9Ex_GetGPUThreadPriority(device, &priority)); REQUIRE(priority == 2);
    OK(IDirect3DDevice9Ex_SetMaximumFrameLatency(device, 1));
    UINT latency = 0; OK(IDirect3DDevice9Ex_GetMaximumFrameLatency(device, &latency)); REQUIRE(latency == 1);
    RECT rect = {0, 0, 16, 16};
    REQUIRE(IDirect3DDevice9Ex_PresentEx(device, &rect, NULL, NULL, NULL, 0) == D3DERR_INVALIDCALL);
    REQUIRE(IDirect3DDevice9Ex_PresentEx(device, NULL, NULL, hwnd, NULL, 0) == D3DERR_INVALIDCALL);
    IDirect3DTexture9 *managed = NULL;
    REQUIRE(IDirect3DDevice9Ex_CreateTexture(device, 8, 8, 1, 0, D3DFMT_A8R8G8B8, D3DPOOL_MANAGED, &managed, NULL) == D3DERR_INVALIDCALL);
    IDirect3DSwapChain9 *chain = NULL; IDirect3DSwapChain9Ex *chainEx = NULL;
    OK(IDirect3DDevice9Ex_GetSwapChain(device, 0, &chain));
    OK(IDirect3DSwapChain9_QueryInterface(chain, &IID_IDirect3DSwapChain9Ex, (void **)&chainEx));
    OK(IDirect3DDevice9Ex_PresentEx(device, NULL, NULL, NULL, NULL, D3DPRESENT_FORCEIMMEDIATE));
    D3DPRESENTSTATS stats = {0};
    HRESULT statistics = IDirect3DSwapChain9Ex_GetPresentStats(chainEx, &stats);
    REQUIRE(statistics == D3D_OK || statistics == D3DERR_PRESENT_STATISTICS_DISJOINT);
    printf("present-statistics=%08lx refresh-count=%u\n", (unsigned long)statistics, stats.PresentRefreshCount);
    UINT count = 0; OK(IDirect3DSwapChain9Ex_GetLastPresentCount(chainEx, &count)); REQUIRE(count > 0);
    OK(IDirect3DDevice9Ex_TestCooperativeLevel(device));
    printf("mode=%ux%u rotation=%d last-present=%u state=%08lx\n", mode.Width, mode.Height, (int)rotation,
        count, (unsigned long)IDirect3DDevice9Ex_CheckDeviceState(device, hwnd));
    REQUIRE(shared_surface(device, reader) == 0);
    REQUIRE(monochrome(factory, device, mode.Format) == 0);
    IDirect3DSwapChain9Ex_Release(chainEx); IDirect3DSwapChain9_Release(chain);
    REQUIRE(window_transitions(device, hwnd, pp, mode) == 0);
    if (argc > 1 && strcmp(argv[1], "--observe") == 0)
        REQUIRE(observe_states(device, hwnd, pp) == 0);
    IDirect3DDevice9Ex_Release(reader); IDirect3DDevice9Ex_Release(device); IDirect3D9Ex_Release(factory);
    DestroyWindow(hwnd);
    return 0;
}
