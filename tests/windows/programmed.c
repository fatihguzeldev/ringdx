// Build each D3D_VERSION as 8, 9, or 90 (9Ex) for both Windows guest widths.
#define COBJMACROS
#include <windows.h>
#include <stddef.h>
#include <stdio.h>

#if D3D_VERSION == 8
#include <d3d8.h>
#define DEVICE IDirect3DDevice8
#define BUFFER IDirect3DVertexBuffer8
#else
#include <d3d9.h>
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

int main(void) {
    HWND window = CreateWindowA("STATIC", "ringdx native", WS_OVERLAPPEDWINDOW,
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
    IDirect3D8 *api = create8(D3D_SDK_VERSION);
    CHECK(api && SUCCEEDED(IDirect3D8_GetAdapterDisplayMode(api, 0, &mode)));
    params.BackBufferFormat = mode.Format;
    hr = IDirect3D8_CreateDevice(api, 0, D3DDEVTYPE_HAL, window,
                                 D3DCREATE_SOFTWARE_VERTEXPROCESSING, &params, &device);
#elif D3D_VERSION == 9
    IDirect3D9 *api = Direct3DCreate9(D3D_SDK_VERSION);
    CHECK(api && SUCCEEDED(IDirect3D9_GetAdapterDisplayMode(api, 0, &mode)));
    params.BackBufferFormat = mode.Format;
    hr = IDirect3D9_CreateDevice(api, 0, D3DDEVTYPE_HAL, window,
                                 D3DCREATE_SOFTWARE_VERTEXPROCESSING, &params, &device);
#else
    IDirect3D9Ex *api = NULL;
    IDirect3DDevice9Ex *ex = NULL;
    hr = Direct3DCreate9Ex(D3D_SDK_VERSION, &api);
    CHECK(SUCCEEDED(hr) && api);
    CHECK(SUCCEEDED(IDirect3D9Ex_GetAdapterDisplayMode(api, 0, &mode)));
    params.BackBufferFormat = mode.Format;
    hr = IDirect3D9Ex_CreateDeviceEx(api, 0, D3DDEVTYPE_HAL, window,
                                     D3DCREATE_SOFTWARE_VERTEXPROCESSING, &params, NULL, &ex);
    device = (DEVICE *)ex;
#endif
    CHECK(SUCCEEDED(hr) && device);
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
    CHECK(SUCCEEDED(IDirect3DDevice9Ex_ResetEx(ex, &params, NULL)));
    D3DVERTEXBUFFER_DESC desc;
    CHECK(SUCCEEDED(IDirect3DVertexBuffer9_GetDesc(buffer, &desc)) && desc.Size == 64);
    IDirect3DVertexBuffer9_Release(buffer);
    IDirect3DDevice9Ex_Release(ex);
    IDirect3D9Ex_Release(api);
#elif D3D_VERSION == 9
    CHECK(IDirect3DDevice9_Reset(device, &params) == D3DERR_INVALIDCALL);
    IDirect3DVertexBuffer9_Release(buffer);
    params.BackBufferWidth = params.BackBufferHeight = 48;
    params.BackBufferFormat = mode.Format;
    CHECK(SUCCEEDED(IDirect3DDevice9_Reset(device, &params)));
    IDirect3DDevice9_Release(device);
    IDirect3D9_Release(api);
#else
    CHECK(IDirect3DDevice8_Reset(device, &params) == D3DERR_INVALIDCALL);
    IDirect3DVertexBuffer8_Release(buffer);
    params.BackBufferWidth = params.BackBufferHeight = 48;
    params.BackBufferFormat = mode.Format;
    CHECK(SUCCEEDED(IDirect3DDevice8_Reset(device, &params)));
    IDirect3DDevice8_Release(device);
    IDirect3D8_Release(api);
    FreeLibrary(module);
#endif
    printf("verified Direct3D %d device/reset, pointer width %u\n", D3D_VERSION, (unsigned)(8 * sizeof(void *)));
    DestroyWindow(window);
    return 0;
}
