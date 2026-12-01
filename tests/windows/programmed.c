// Build each D3D_VERSION as 8, 9, or 90 (9Ex) for both Windows guest widths.
#define COBJMACROS
#include <windows.h>
#include <stddef.h>
#include <stdio.h>
#include <string.h>

#if D3D_VERSION == 8
#include <d3d8.h>
#define DEVICE IDirect3DDevice8
#define BUFFER IDirect3DVertexBuffer8
#else
#include <d3d9.h>
#include <d3d11.h>
#define DEVICE IDirect3DDevice9
#define BUFFER IDirect3DVertexBuffer9
#endif

#define CHECK(expr) do { if (!(expr)) { fprintf(stderr, "line %d: %s\n", __LINE__, #expr); return 1; } } while (0)

#if D3D_VERSION == 8
_Static_assert(sizeof(D3DPRESENT_PARAMETERS) == (sizeof(HWND) == 8 ? 56 : 52), "D3D8 parameters");
_Static_assert(sizeof(D3DCAPS8) == 212 && offsetof(D3DCAPS8, VertexShaderVersion) == 196, "D3DCAPS8");
_Static_assert(offsetof(D3DPRESENT_PARAMETERS, hDeviceWindow) == 24, "D3D8 HWND");
#elif D3D_VERSION == 9 || D3D_VERSION == 90
_Static_assert(sizeof(D3DPRESENT_PARAMETERS) == (sizeof(HWND) == 8 ? 64 : 56), "D3D9 parameters");
_Static_assert(offsetof(D3DPRESENT_PARAMETERS, hDeviceWindow) == (sizeof(HWND) == 8 ? 32 : 28), "D3D9 HWND");
_Static_assert(offsetof(D3DPRESENT_PARAMETERS, MultiSampleQuality) == 20, "D3D9 quality");
_Static_assert(sizeof(D3DCAPS9) == 304 && offsetof(D3DCAPS9, NumSimultaneousRTs) == 240, "D3DCAPS9");
_Static_assert(sizeof(D3DDISPLAYMODEEX) == 24, "display mode");
#else
#error Define D3D_VERSION as 8, 9 or 90.
#endif

#define COUNT(a) (sizeof(a) / sizeof((a)[0]))
static void trace_hr(const char *call, HRESULT hr) {
    printf("%s = 0x%08lx\n", call, (unsigned long)(DWORD)hr);
}

#if D3D_VERSION != 8
static int finish_query(IDirect3DQuery9 *query, void *result, DWORD size) {
    DWORD start = GetTickCount();
    HRESULT hr;
    do {
        hr = IDirect3DQuery9_GetData(query, result, size, D3DGETDATA_FLUSH);
        if (hr == S_FALSE) Sleep(1);
    } while (hr == S_FALSE && GetTickCount() - start < 5000);
    trace_hr("query completion", hr);
    return hr == S_OK;
}
#endif

#include "reset_trace.h"
#include "fill_trace.h"
#if D3D_VERSION == 8
#include "programmed8.h"
#endif

static int shader_and_surfaces(DEVICE *device) {
    // ps_1_1: mov r0,v0
    static const DWORD code[] = { 0xffff0101, 1, 0x800f0000, 0x90e40000, 0xffff };
    static const struct { float x, y, z, rhw; DWORD color; } triangle[] = {
        { 1, 1, .5f, 1, 0xff2060b0 }, { 7, 1, .5f, 1, 0xff2060b0 }, { 1, 7, .5f, 1, 0xff2060b0 }
    };
    struct { DWORD code[COUNT(code)], guard; } returned = {{0}, 0xcdcdcdcd};
    HRESULT hr;
#if D3D_VERSION == 8
    IDirect3DSurface8 *target = NULL, *original = NULL, *read = NULL;
    D3DCAPS8 caps;
    DWORD shader = 0, size = 0;
    CHECK(SUCCEEDED(IDirect3DDevice8_GetDeviceCaps(device, &caps)));
    CHECK(patch_and_profile8(device, caps) == 0);
    if (caps.PixelShaderVersion < D3DPS_VERSION(1,1)) { puts("no ps_1_1"); return 0; }
    CHECK(SUCCEEDED(IDirect3DDevice8_CreatePixelShader(device, code, &shader)));
    CHECK(SUCCEEDED(IDirect3DDevice8_GetPixelShaderFunction(device, shader, NULL, &size)) && size == sizeof(code));
    CHECK(SUCCEEDED(IDirect3DDevice8_GetPixelShaderFunction(device, shader, returned.code, &size)));
    CHECK(SUCCEEDED(IDirect3DDevice8_GetRenderTarget(device, &original)));
    CHECK(SUCCEEDED(IDirect3DDevice8_CreateRenderTarget(device, 8, 8, D3DFMT_A8R8G8B8, D3DMULTISAMPLE_NONE, TRUE, &target)));
    CHECK(SUCCEEDED(IDirect3DDevice8_SetRenderTarget(device, target, NULL)));
    CHECK(SUCCEEDED(IDirect3DDevice8_SetVertexShader(device, D3DFVF_XYZRHW | D3DFVF_DIFFUSE)));
    CHECK(SUCCEEDED(IDirect3DDevice8_SetPixelShader(device, shader)));
#else
    IDirect3DSurface9 *target = NULL, *original = NULL, *read = NULL;
    IDirect3DPixelShader9 *shader = NULL;
    IDirect3DQuery9 *occlusion = NULL;
    D3DCAPS9 caps;
    UINT size = 0;
    CHECK(SUCCEEDED(IDirect3DDevice9_GetDeviceCaps(device, &caps)));
    if (caps.PixelShaderVersion < D3DPS_VERSION(1,1)) { puts("no ps_1_1"); return 0; }
    CHECK(SUCCEEDED(IDirect3DDevice9_CreatePixelShader(device, code, &shader)));
    CHECK(SUCCEEDED(IDirect3DPixelShader9_GetFunction(shader, NULL, &size)) && size == sizeof(code));
    CHECK(SUCCEEDED(IDirect3DPixelShader9_GetFunction(shader, returned.code, &size)));
    CHECK(SUCCEEDED(IDirect3DDevice9_GetRenderTarget(device, 0, &original)));
    CHECK(SUCCEEDED(IDirect3DDevice9_CreateRenderTarget(device, 8, 8, D3DFMT_A8R8G8B8, D3DMULTISAMPLE_NONE, 0, FALSE, &target, NULL)));
    CHECK(SUCCEEDED(IDirect3DDevice9_SetRenderTarget(device, 0, target)));
    CHECK(SUCCEEDED(IDirect3DDevice9_SetFVF(device, D3DFVF_XYZRHW | D3DFVF_DIFFUSE)));
    CHECK(SUCCEEDED(IDirect3DDevice9_SetPixelShader(device, shader)));
    const HRESULT probe = IDirect3DDevice9_CreateQuery(device, D3DQUERYTYPE_OCCLUSION, NULL);
    hr = IDirect3DDevice9_CreateQuery(device, D3DQUERYTYPE_OCCLUSION, &occlusion);
    trace_hr("CreateQuery(OCCLUSION,null)", probe);
    trace_hr("CreateQuery(OCCLUSION,object)", hr);
    CHECK(SUCCEEDED(probe) == SUCCEEDED(hr) && (!SUCCEEDED(hr) || occlusion));
#endif
    CHECK(size == sizeof(code) && memcmp(code, returned.code, sizeof(code)) == 0 && returned.guard == 0xcdcdcdcd);
    CHECK(SUCCEEDED(device->lpVtbl->SetRenderState(device, D3DRS_CULLMODE, D3DCULL_NONE)));
    CHECK(SUCCEEDED(device->lpVtbl->SetRenderState(device, D3DRS_ZENABLE, FALSE)));
    CHECK(SUCCEEDED(device->lpVtbl->SetRenderState(device, D3DRS_LIGHTING, FALSE)));
    CHECK(SUCCEEDED(device->lpVtbl->Clear(device, 0, NULL, D3DCLEAR_TARGET, 0xff000000, 1.0f, 0)));
    CHECK(SUCCEEDED(device->lpVtbl->BeginScene(device)));
#if D3D_VERSION != 8
    if (occlusion) CHECK(SUCCEEDED(IDirect3DQuery9_Issue(occlusion, D3DISSUE_BEGIN)));
#endif
    hr = device->lpVtbl->DrawPrimitiveUP(device, D3DPT_TRIANGLELIST, 1, triangle, sizeof(triangle[0]));
    trace_hr("DrawPrimitiveUP", hr); CHECK(SUCCEEDED(hr));
#if D3D_VERSION != 8
    if (occlusion) CHECK(SUCCEEDED(IDirect3DQuery9_Issue(occlusion, D3DISSUE_END)));
#endif
    CHECK(SUCCEEDED(device->lpVtbl->EndScene(device)));
#if D3D_VERSION == 8
    CHECK(SUCCEEDED(IDirect3DDevice8_SetPixelShader(device, 0)));
    CHECK(SUCCEEDED(IDirect3DDevice8_DeletePixelShader(device, shader)));
    CHECK(SUCCEEDED(IDirect3DDevice8_SetRenderTarget(device, original, NULL)));
    CHECK(SUCCEEDED(IDirect3DDevice8_CreateImageSurface(device, 8, 8, D3DFMT_A8R8G8B8, &read)));
    D3DLOCKED_RECT initial;
    CHECK(SUCCEEDED(IDirect3DSurface8_LockRect(read, &initial, NULL, 0)));
    for (int y = 0; y < 8; y++) memset((BYTE *)initial.pBits + y * initial.Pitch, 0xcd, 8 * sizeof(DWORD));
    CHECK(SUCCEEDED(IDirect3DSurface8_UnlockRect(read)));
    const RECT regions[] = {{1, 1, 4, 4}, {7, 7, 8, 8}};
    hr = IDirect3DDevice8_CopyRects(device, target, regions, COUNT(regions), read, NULL);
    trace_hr("CopyRects(render target to image, same offsets)", hr);
    CHECK(SUCCEEDED(hr));
#else
    if (occlusion) {
        DWORD passed = 0;
        CHECK(finish_query(occlusion, &passed, sizeof(passed)));
        printf("passing single-sample fragments = %lu\n", (unsigned long)passed);
        CHECK(passed > 1 && passed <= 64);
        IDirect3DQuery9_Release(occlusion);
    }
    CHECK(SUCCEEDED(IDirect3DDevice9_SetPixelShader(device, NULL)));
    IDirect3DPixelShader9_Release(shader);
    CHECK(SUCCEEDED(IDirect3DDevice9_SetRenderTarget(device, 0, original)));
    CHECK(SUCCEEDED(IDirect3DDevice9_CreateOffscreenPlainSurface(device, 8, 8, D3DFMT_A8R8G8B8, D3DPOOL_SYSTEMMEM, &read, NULL)));
    CHECK(SUCCEEDED(IDirect3DDevice9_GetRenderTargetData(device, target, read)));
#endif
    D3DLOCKED_RECT map;
    CHECK(SUCCEEDED(read->lpVtbl->LockRect(read, &map, NULL, D3DLOCK_READONLY)));
    DWORD inside, outside;
    memcpy(&inside, (BYTE *)map.pBits + 2 * map.Pitch + 2 * sizeof(DWORD), sizeof(inside));
    memcpy(&outside, (BYTE *)map.pBits + 7 * map.Pitch + 7 * sizeof(DWORD), sizeof(outside));
    printf("pixel (2,2) = %08lx, (7,7) = %08lx\n", (unsigned long)inside, (unsigned long)outside);
    CHECK(inside == 0xff2060b0 && outside == 0xff000000);
#if D3D_VERSION == 8
    DWORD untouched;
    memcpy(&untouched, map.pBits, sizeof(untouched));
    CHECK(untouched == 0xcdcdcdcd);
#endif
    CHECK(SUCCEEDED(read->lpVtbl->UnlockRect(read)));
    CHECK(trace_polygon_fill(device, target, original, read) == 0);
    read->lpVtbl->Release(read);
#if D3D_VERSION == 8
    CHECK(dependent_sample8(device,target,original)==0);
#endif
    target->lpVtbl->Release(target);
    original->lpVtbl->Release(original);
    return 0;
}

#if D3D_VERSION != 8
static int caller_texture_memory(DEVICE *device) {
    DWORD pixels[4] = {0, 0, 0, 0};
    HANDLE memory = pixels;
    IDirect3DTexture9 *texture = NULL;
    IDirect3DSurface9 *level = NULL;
    D3DLOCKED_RECT lock;
    RECT bottom = {0, 1, 2, 2};

    HRESULT hr = IDirect3DDevice9_CreateTexture(device, 2, 2, 1, 0, D3DFMT_A8R8G8B8,
                                                D3DPOOL_SYSTEMMEM, &texture, &memory);
    trace_hr("CreateTexture(caller memory)", hr);
    CHECK(SUCCEEDED(hr) && texture);
    CHECK(SUCCEEDED(IDirect3DTexture9_GetSurfaceLevel(texture, 0, &level)));
    IDirect3DTexture9_Release(texture);
    pixels[3] = 0xff543210;
    CHECK(SUCCEEDED(IDirect3DSurface9_LockRect(level, &lock, &bottom, 0)));
    CHECK(lock.Pitch == 2 * (INT)sizeof(DWORD));
    DWORD observed;
    memcpy(&observed, (BYTE *)lock.pBits + sizeof(DWORD), sizeof(observed));
    CHECK(observed == pixels[3]);
    const DWORD changed = 0xff204080;
    memcpy(lock.pBits, &changed, sizeof(changed));
    CHECK(SUCCEEDED(IDirect3DSurface9_UnlockRect(level)));
    CHECK(pixels[2] == changed && pixels[3] == observed && pixels[0] == 0 && pixels[1] == 0);
    IDirect3DSurface9_Release(level);
    return 0;
}

// The 9 and 11 devices use the default hardware adapter. The guest observes native RGBA bytes.
static int shared_target11(DEVICE *device) {
    static const IID texture_iid = {0x6f15aaf2,0xd208,0x4e89,{0x9a,0xb4,0x48,0x95,0x35,0xd3,0x4f,0x9c}};
    HMODULE module = LoadLibraryW(L"d3d11.dll");
    if (!module) { puts("D3D11 runtime unavailable"); return 0; }
    PFN_D3D11_CREATE_DEVICE create = (PFN_D3D11_CREATE_DEVICE)(void *)GetProcAddress(module, "D3D11CreateDevice");
    CHECK(create != NULL);
    HANDLE handle = NULL;
    IDirect3DTexture9 *source = NULL;
    HRESULT hr = IDirect3DDevice9_CreateTexture(device, 4, 4, 1, D3DUSAGE_RENDERTARGET,
        D3DFMT_A8B8G8R8, D3DPOOL_DEFAULT, &source, &handle);
    trace_hr("CreateTexture(shared RGBA for D3D11)", hr);
    if (FAILED(hr) || !handle) {
        if (source) IDirect3DTexture9_Release(source);
        FreeLibrary(module); return 0;
    }
    ID3D11Device *consumer = NULL;
    ID3D11DeviceContext *context = NULL;
    D3D_FEATURE_LEVEL level;
    CHECK(SUCCEEDED(create(NULL, D3D_DRIVER_TYPE_HARDWARE, NULL, 0, NULL, 0, D3D11_SDK_VERSION,
        &consumer, &level, &context)));
    ID3D11Texture2D *opened = NULL;
    ID3D11RenderTargetView *view = NULL;
    CHECK(SUCCEEDED(ID3D11Device_OpenSharedResource(consumer, handle, &texture_iid, (void **)&opened)));
    CHECK(SUCCEEDED(ID3D11Device_CreateRenderTargetView(consumer, (ID3D11Resource *)opened, NULL, &view)));
    ID3D11Query *done = NULL;
    D3D11_QUERY_DESC marker = { D3D11_QUERY_EVENT, 0 };
    CHECK(SUCCEEDED(ID3D11Device_CreateQuery(consumer, &marker, &done)));
    const FLOAT color[4] = { 1, .25f, 0, .5f };
    ID3D11DeviceContext_ClearRenderTargetView(context, view, color);
    ID3D11DeviceContext_End(context, (ID3D11Asynchronous *)done);
    ID3D11DeviceContext_Flush(context);
    DWORD start = GetTickCount();
    do {
        hr = ID3D11DeviceContext_GetData(context, (ID3D11Asynchronous *)done, NULL, 0, D3D11_ASYNC_GETDATA_DONOTFLUSH);
        if (hr == S_FALSE) Sleep(1);
    } while (hr == S_FALSE && GetTickCount() - start < 5000);
    CHECK(hr == S_OK);
    IDirect3DSurface9 *surface = NULL, *read = NULL;
    CHECK(SUCCEEDED(IDirect3DTexture9_GetSurfaceLevel(source, 0, &surface)));
    CHECK(SUCCEEDED(IDirect3DDevice9_CreateOffscreenPlainSurface(device, 4, 4, D3DFMT_A8B8G8R8, D3DPOOL_SYSTEMMEM, &read, NULL)));
    CHECK(SUCCEEDED(IDirect3DDevice9_GetRenderTargetData(device, surface, read)));
    D3DLOCKED_RECT lock;
    CHECK(SUCCEEDED(IDirect3DSurface9_LockRect(read, &lock, NULL, D3DLOCK_READONLY)));
    const BYTE expected[4] = {255, 64, 0, 128};
    for (int row = 0; row < 4; row++)
        for (int col = 0; col < 4; col++)
            CHECK(memcmp((BYTE *)lock.pBits + row * lock.Pitch + col * 4, expected, 4) == 0);
    CHECK(SUCCEEDED(IDirect3DSurface9_UnlockRect(read)));
    IDirect3DSurface9_Release(read); IDirect3DSurface9_Release(surface);
    ID3D11Query_Release(done); ID3D11RenderTargetView_Release(view); ID3D11Texture2D_Release(opened);
    IDirect3DTexture9_Release(source);
    ID3D11DeviceContext_Flush(context);
    opened = NULL;
    hr = ID3D11Device_OpenSharedResource(consumer, handle, &texture_iid, (void **)&opened);
    trace_hr("OpenSharedResource(after last release)", hr);
    CHECK(FAILED(hr) && !opened);
    ID3D11DeviceContext_Release(context); ID3D11Device_Release(consumer);
    FreeLibrary(module);
    return 0;
}
static int shared_target(DEVICE *producer, DEVICE *consumer) {
    HANDLE handle = NULL;
    IDirect3DTexture9 *source = NULL, *opened = NULL;
    IDirect3DSurface9 *a = NULL, *b = NULL, *cpu = NULL;
    IDirect3DQuery9 *fence = NULL;
    HRESULT hr = IDirect3DDevice9_CreateTexture(producer, 4, 4, 1, D3DUSAGE_RENDERTARGET, D3DFMT_A8R8G8B8, D3DPOOL_DEFAULT, &source, &handle);
    trace_hr("CreateTexture(shared export)", hr);
    if (FAILED(hr) || !handle) { if (source) IDirect3DTexture9_Release(source); return 0; }
    hr = IDirect3DDevice9_CreateTexture(consumer, 4, 4, 1, D3DUSAGE_RENDERTARGET, D3DFMT_A8R8G8B8, D3DPOOL_DEFAULT, &opened, &handle);
    trace_hr("CreateTexture(shared import)", hr);
    CHECK(SUCCEEDED(hr) && opened);
    CHECK(SUCCEEDED(IDirect3DTexture9_GetSurfaceLevel(source, 0, &a)));
    CHECK(SUCCEEDED(IDirect3DTexture9_GetSurfaceLevel(opened, 0, &b)));
    CHECK(SUCCEEDED(IDirect3DDevice9_ColorFill(producer, a, NULL, 0xff806040)));
    CHECK(SUCCEEDED(IDirect3DDevice9_CreateQuery(producer, D3DQUERYTYPE_EVENT, &fence)));
    BOOL done = FALSE;
    CHECK(SUCCEEDED(IDirect3DQuery9_Issue(fence, D3DISSUE_END)) && finish_query(fence, &done, sizeof(done)) && done);
    CHECK(SUCCEEDED(IDirect3DDevice9_CreateOffscreenPlainSurface(consumer, 4, 4, D3DFMT_A8R8G8B8, D3DPOOL_SYSTEMMEM, &cpu, NULL)));
    CHECK(SUCCEEDED(IDirect3DDevice9_GetRenderTargetData(consumer, b, cpu)));
    D3DLOCKED_RECT lock;
    DWORD color;
    CHECK(SUCCEEDED(IDirect3DSurface9_LockRect(cpu, &lock, NULL, D3DLOCK_READONLY)));
    memcpy(&color, lock.pBits, sizeof(color));
    CHECK(SUCCEEDED(IDirect3DSurface9_UnlockRect(cpu)));
    CHECK(color == 0xff806040);
    IDirect3DQuery9_Release(fence); IDirect3DSurface9_Release(cpu);
    IDirect3DSurface9_Release(b); IDirect3DSurface9_Release(a);
    IDirect3DTexture9_Release(opened); IDirect3DTexture9_Release(source);
    return 0;
}
#endif

#if D3D_VERSION == 90
static int flipex_rejections(IDirect3D9Ex *api, D3DPRESENT_PARAMETERS params) {
    static const GUID chain_iid = {0x91886caf, 0x1c3d, 0x4d2e, {0xa0,0xab,0x3e,0x4c,0x7d,0x8d,0x33,0x03}};
    HWND window = CreateWindowA("STATIC", "flipex", WS_OVERLAPPEDWINDOW, 0, 0, 48, 48,
                                NULL, NULL, GetModuleHandleA(NULL), NULL);
    CHECK(window);
    params.hDeviceWindow = window;
    params.BackBufferWidth = params.BackBufferHeight = 32;
    params.BackBufferCount = 2;
    params.Flags = 0;
    params.SwapEffect = D3DSWAPEFFECT_FLIPEX;
    IDirect3DDevice9Ex *device = NULL;
    HRESULT hr = IDirect3D9Ex_CreateDeviceEx(api, 0, D3DDEVTYPE_HAL, window,
        D3DCREATE_SOFTWARE_VERTEXPROCESSING | D3DCREATE_ENABLE_PRESENTSTATS,
        &params, NULL, &device);
    trace_hr("CreateDeviceEx(FLIPEX)", hr);
    if (FAILED(hr)) { DestroyWindow(window); return 0; }
    IDirect3DSwapChain9 *base = NULL;
    IDirect3DSwapChain9Ex *chain = NULL;
    CHECK(SUCCEEDED(IDirect3DDevice9Ex_GetSwapChain(device, 0, &base)));
    CHECK(SUCCEEDED(IDirect3DSwapChain9_QueryInterface(base, &chain_iid, (void **)&chain)));
    UINT before = 0xcdcdcdcd, after = 0xcdcdcdcd;
    CHECK(SUCCEEDED(IDirect3DSwapChain9Ex_GetLastPresentCount(chain, &before)));
    RECT rect = {0,0,10,10};
    struct { RGNDATAHEADER head; RECT rect; } dirty = {
        {sizeof(RGNDATAHEADER), RDH_RECTANGLES, 1, sizeof(RECT), {0,0,10,10}}, {0,0,10,10}
    };
    for (unsigned i = 0; i < 4; ++i) {
        hr = IDirect3DDevice9Ex_PresentEx(device, i == 0 ? &rect : NULL, i == 1 ? &rect : NULL,
            i == 2 ? window : NULL, i == 3 ? (const RGNDATA *)&dirty : NULL, 0);
        static const char *const cases[] = {"FLIPEX source", "FLIPEX destination", "FLIPEX window override", "FLIPEX dirty region"};
        trace_hr(cases[i], hr);
        CHECK(FAILED(hr));
        CHECK(SUCCEEDED(IDirect3DSwapChain9Ex_GetLastPresentCount(chain, &after)) && before == after);
    }
    hr = IDirect3DDevice9Ex_PresentEx(device, NULL, NULL, NULL, NULL, 0);
    trace_hr("valid FLIPEX after rejected presents", hr);
    CHECK(SUCCEEDED(hr));
    CHECK(SUCCEEDED(IDirect3DSwapChain9Ex_GetLastPresentCount(chain, &after)));
    printf("FLIPEX accepted id %u -> %u\n", before, after);
    D3DPRESENTSTATS stats = {0};
    trace_hr("first GetPresentStats", IDirect3DSwapChain9Ex_GetPresentStats(chain, &stats));
    IDirect3DSwapChain9Ex_Release(chain); IDirect3DSwapChain9_Release(base);
    IDirect3DDevice9Ex_Release(device); DestroyWindow(window);
    return 0;
}
#endif

#include "present_copy.h"

int main(void) {
    WNDCLASSA wc = {0};
    wc.hInstance = GetModuleHandleA(NULL);
    wc.lpfnWndProc = fixture_window;
    wc.lpszClassName = "ringdx_programmed_fixture";
    CHECK(RegisterClassA(&wc));
    HWND window = CreateWindowA(wc.lpszClassName, "ringdx native", WS_OVERLAPPEDWINDOW,
                                0, 0, 100, 100, NULL, NULL, GetModuleHandleA(NULL), NULL);
    CHECK(window != NULL);
    D3DPRESENT_PARAMETERS params = {0};
    params.Windowed = TRUE;
    params.BackBufferWidth = 32;
    params.BackBufferHeight = 32;
    params.SwapEffect = D3DSWAPEFFECT_DISCARD;
    params.hDeviceWindow = window;
    D3DDISPLAYMODE mode;
    DEVICE *device = NULL;
    BUFFER *buffer = NULL;
    HRESULT hr;

#if D3D_VERSION == 8
    HMODULE module = LoadLibraryW(L"d3d8.dll");
    CHECK(module != NULL);
    typedef IDirect3D8 *(WINAPI *Create8)(UINT);
    Create8 create8 = (Create8)(void *)GetProcAddress(module, "Direct3DCreate8");
    CHECK(create8 != NULL);
    IDirect3D8 *baseline = create8(120);
    IDirect3D8 *api = create8(220);
    printf("Direct3DCreate8 accepted SDK 120=%u 220=%u\n", baseline != NULL, api != NULL);
    if (!api) api = baseline;
    else if (baseline) IDirect3D8_Release(baseline);
    CHECK(api && SUCCEEDED(IDirect3D8_GetAdapterDisplayMode(api, 0, &mode)));
    params.BackBufferFormat = mode.Format;
    hr = IDirect3D8_CreateDevice(api, 0, D3DDEVTYPE_HAL, window,
                                 D3DCREATE_SOFTWARE_VERTEXPROCESSING | D3DCREATE_MULTITHREADED, &params, &device);
#elif D3D_VERSION == 9
    IDirect3D9 *api = Direct3DCreate9(D3D_SDK_VERSION);
    CHECK(api && SUCCEEDED(IDirect3D9_GetAdapterDisplayMode(api, 0, &mode)));
    params.BackBufferFormat = mode.Format;
    hr = IDirect3D9_CreateDevice(api, 0, D3DDEVTYPE_HAL, window,
                                 D3DCREATE_SOFTWARE_VERTEXPROCESSING | D3DCREATE_MULTITHREADED, &params, &device);
#else
    IDirect3D9Ex *api = NULL;
    IDirect3DDevice9Ex *ex = NULL;
    hr = Direct3DCreate9Ex(D3D_SDK_VERSION, &api);
    CHECK(SUCCEEDED(hr) && api);
    CHECK(SUCCEEDED(IDirect3D9Ex_GetAdapterDisplayMode(api, 0, &mode)));
    params.BackBufferFormat = mode.Format;
    hr = IDirect3D9Ex_CreateDeviceEx(api, 0, D3DDEVTYPE_HAL, window,
                                     D3DCREATE_SOFTWARE_VERTEXPROCESSING | D3DCREATE_MULTITHREADED, &params, NULL, &ex);
    device = (DEVICE *)ex;
#endif
    CHECK(SUCCEEDED(hr) && device);
    CHECK(copy_presents(device, params) == 0);
    CHECK(shader_and_surfaces(device) == 0);
#if D3D_VERSION != 8
    CHECK(caller_texture_memory(device) == 0);
    CHECK(shared_target11(device) == 0);
#endif
    hr = device->lpVtbl->Present(device, NULL, NULL, NULL, NULL);
    trace_hr("Present", hr); CHECK(SUCCEEDED(hr));
#if D3D_VERSION == 90
    CHECK(flipex_rejections(api, params) == 0);
    UINT latency = 0;
    CHECK(SUCCEEDED(IDirect3DDevice9Ex_SetMaximumFrameLatency(ex, 2)));
    CHECK(SUCCEEDED(IDirect3DDevice9Ex_GetMaximumFrameLatency(ex, &latency)) && latency == 2);
    hr = IDirect3DDevice9Ex_SetMaximumFrameLatency(ex, 31);
    trace_hr("SetMaximumFrameLatency(31)", hr);
    CHECK(hr == D3DERR_INVALIDCALL);
    hr = IDirect3DDevice9Ex_PresentEx(ex, NULL, NULL, NULL, NULL, 0);
    trace_hr("PresentEx", hr); CHECK(SUCCEEDED(hr));
    IDirect3DDevice9Ex *reader = NULL;
    D3DPRESENT_PARAMETERS reader_params = params;
    CHECK(SUCCEEDED(IDirect3D9Ex_CreateDeviceEx(api, 0, D3DDEVTYPE_HAL, window,
          D3DCREATE_SOFTWARE_VERTEXPROCESSING, &reader_params, NULL, &reader)));
    CHECK(shared_target(device, (DEVICE *)reader) == 0);
    IDirect3DDevice9Ex_Release(reader);
#elif D3D_VERSION == 9
    IDirect3DDevice9 *reader = NULL;
    D3DPRESENT_PARAMETERS reader_params = params;
    CHECK(SUCCEEDED(IDirect3D9_CreateDevice(api, 0, D3DDEVTYPE_HAL, window,
          D3DCREATE_SOFTWARE_VERTEXPROCESSING, &reader_params, &reader)));
    CHECK(shared_target(device, reader) == 0);
    IDirect3DDevice9_Release(reader);
#endif
    D3DPRESENT_PARAMETERS other = params;
    other.BackBufferWidth = other.BackBufferHeight = 44;
    CHECK(traced_reset(device, &other, "reset with foreign thread", TRUE) == D3DERR_INVALIDCALL);
    other = params;
#if D3D_VERSION == 90
    IDirect3DSurface9 *custom = NULL, *back = NULL, *bound = NULL;
    D3DVIEWPORT9 viewport = {1, 1, 4, 4, .25f, .75f};
    RECT scissor = {1, 1, 5, 5};
    CHECK(SUCCEEDED(IDirect3DDevice9_CreateRenderTarget(device, 16, 16, D3DFMT_A8R8G8B8,
        D3DMULTISAMPLE_NONE, 0, FALSE, &custom, NULL)));
    CHECK(SUCCEEDED(IDirect3DDevice9_SetRenderTarget(device, 0, custom)));
    CHECK(SUCCEEDED(IDirect3DDevice9_SetViewport(device, &viewport)));
    CHECK(SUCCEEDED(IDirect3DDevice9_SetScissorRect(device, &scissor)));
    other.BackBufferWidth = 52;
    other.BackBufferHeight = 48;
#endif
    CHECK(SUCCEEDED(traced_reset(device, &other, "creator reset without outstanding buffers", FALSE)));
#if D3D_VERSION == 90
    CHECK(SUCCEEDED(IDirect3DDevice9_GetViewport(device, &viewport)));
    CHECK(SUCCEEDED(IDirect3DDevice9_GetScissorRect(device, &scissor)));
    CHECK(viewport.X == 0 && viewport.Y == 0 && viewport.Width == 52 && viewport.Height == 48);
    CHECK(viewport.MinZ == .25f && viewport.MaxZ == .75f);
    CHECK(scissor.left == 0 && scissor.top == 0 && scissor.right == 52 && scissor.bottom == 48);
    CHECK(SUCCEEDED(IDirect3DDevice9_GetBackBuffer(device, 0, 0, D3DBACKBUFFER_TYPE_MONO, &back)));
    CHECK(SUCCEEDED(IDirect3DDevice9_GetRenderTarget(device, 0, &bound)));
    CHECK(back == bound && bound != custom);
    IDirect3DSurface9_Release(bound);
    IDirect3DSurface9_Release(back);
    IDirect3DSurface9_Release(custom);
#endif
#if D3D_VERSION == 8
    hr = IDirect3DDevice8_CreateVertexBuffer(device, 64, D3DUSAGE_DYNAMIC, 0,
                                             D3DPOOL_DEFAULT, &buffer);
#else
    hr = IDirect3DDevice9_CreateVertexBuffer(device, 64, D3DUSAGE_DYNAMIC, 0,
                                             D3DPOOL_DEFAULT, &buffer, NULL);
#endif
    CHECK(SUCCEEDED(hr) && buffer);
    params.BackBufferWidth = params.BackBufferHeight = 48;
#if D3D_VERSION == 90
    D3DPRESENT_PARAMETERS invalid = params;
    invalid.SwapEffect = (D3DSWAPEFFECT)0;
    CHECK(traced_reset(device, &invalid, "ex rejected swap effect", FALSE) == D3DERR_INVALIDCALL);
    CHECK(SUCCEEDED(traced_reset(device, &params, "ex reset with retained default buffer", FALSE)));
    D3DVERTEXBUFFER_DESC desc;
    CHECK(SUCCEEDED(IDirect3DVertexBuffer9_GetDesc(buffer, &desc)) && desc.Size == 64);
    IDirect3DVertexBuffer9_Release(buffer);
    IDirect3DDevice9Ex_Release(ex);
    IDirect3D9Ex_Release(api);
#elif D3D_VERSION == 9
    CHECK(traced_reset(device, &params, "classic reset with retained default buffer", FALSE) == D3DERR_INVALIDCALL);
    IDirect3DVertexBuffer9_Release(buffer);
    params.BackBufferWidth = params.BackBufferHeight = 48;
    params.BackBufferFormat = mode.Format;
    CHECK(SUCCEEDED(traced_reset(device, &params, "classic reset after release", FALSE)));
    IDirect3DDevice9_Release(device);
    IDirect3D9_Release(api);
#else
    CHECK(traced_reset(device, &params, "classic reset with retained default buffer", FALSE) == D3DERR_INVALIDCALL);
    IDirect3DVertexBuffer8_Release(buffer);
    params.BackBufferWidth = params.BackBufferHeight = 48;
    params.BackBufferFormat = mode.Format;
    CHECK(SUCCEEDED(traced_reset(device, &params, "classic reset after release", FALSE)));
    IDirect3DDevice8_Release(device);
    IDirect3D8_Release(api);
    FreeLibrary(module);
#endif
    printf("verified Direct3D %d shader, surfaces, presentation and reset, pointer width %u\n", D3D_VERSION, (unsigned)(8 * sizeof(void *)));
    DestroyWindow(window);
    UnregisterClassA(wc.lpszClassName, wc.hInstance);
    return 0;
}
