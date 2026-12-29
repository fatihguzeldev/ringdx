// In a Windows PowerShell shell with Zig 0.14.1, run from the checkout root:
// foreach ($cpu in "x86","x86_64") {
//   foreach ($v in 8,9) {
//     zig cc -target "$cpu-windows-gnu" "-DAPI=$v" tests/windows/programmed_identity.c -o "$cpu-$v.exe" -ld3d9 -ldxgi -ldxguid -luuid -luser32
//     & ".\$cpu-$v.exe" > "$cpu-$v.log" 2>&1
//   }
// }
// Use a desktop with two active outputs to exercise secondary selection.
#define WIN32_LEAN_AND_MEAN
#define COBJMACROS
#include <windows.h>
#include <stdio.h>
#if API == 8
#include <d3d8.h>
#elif API == 9
#include <d3d9.h>
#include <dxgi.h>
#else
#error Define API as 8 or 9
#endif

#define RELEASE(p)                                                                                             \
    do {                                                                                                       \
        if (p)                                                                                                 \
            IUnknown_Release((IUnknown *)(p));                                                                 \
    } while (0)
#define CALL(expr)                                                                                             \
    do {                                                                                                       \
        hr = (expr);                                                                                           \
        printf("%s hr=%08lx\n", #expr, (unsigned long)hr);                                                     \
        if (FAILED(hr))                                                                                        \
            goto done;                                                                                         \
    } while (0)
#define CHECK(expr)                                                                                            \
    do {                                                                                                       \
        if (!(expr)) {                                                                                         \
            fprintf(stderr, "line %d failed %s\n", __LINE__, #expr);                                           \
            hr = E_FAIL;                                                                                       \
            goto done;                                                                                         \
        }                                                                                                      \
    } while (0)
#define GUARD 0x52387761u

static HRESULT identity(IUnknown *object, REFIID iid, const char *name)
{
    const GUID missing = {0x5a172344, 0xeee1, 0xffff, {1, 2, 3, 4, 5, 6, 7, 8}};
    IUnknown *self = NULL, *a = NULL, *b = NULL;
    struct {
        IUnknown *value;
        DWORD guard;
    } out = {(IUnknown *)(UINT_PTR)1, GUARD};
    HRESULT hr;
    printf("interface %s\n", name);
    CALL(IUnknown_QueryInterface(object, iid, (void **)&self));
    CALL(IUnknown_QueryInterface(object, &IID_IUnknown, (void **)&a));
    CALL(IUnknown_QueryInterface(self, &IID_IUnknown, (void **)&b));
    CHECK(a == b && a);
    hr = IUnknown_QueryInterface(object, &missing, (void **)&out.value);
    printf("missing hr=%08lx output=%p guard=%08lx\n", (unsigned long)hr, (void *)out.value, out.guard);
    CHECK(hr == E_NOINTERFACE && !out.value && out.guard == GUARD);
    hr = S_OK;
done:
    RELEASE(b);
    RELEASE(a);
    RELEASE(self);
    return hr;
}
#define ID(p, type) CALL(identity((IUnknown *)(p), &IID_##type, #type))

#if API == 8
static HRESULT sdk8(HWND window, UINT sdk)
{
    HMODULE dll = LoadLibraryW(L"d3d8.dll");
    if (!dll)
        return E_FAIL;
    typedef IDirect3D8 *(WINAPI * Create8)(UINT);
    Create8 create = (Create8)(void *)GetProcAddress(dll, "Direct3DCreate8");
    IDirect3D8 *api = create ? create(sdk) : NULL;
    IDirect3DDevice8 *device = NULL;
    IDirect3DVertexBuffer8 *vb = NULL;
    IDirect3DIndexBuffer8 *ib = NULL;
    IDirect3DTexture8 *tex = NULL;
    IDirect3DCubeTexture8 *cube = NULL;
    IDirect3DVolumeTexture8 *volume = NULL;
    IDirect3DSurface8 *level = NULL, *face = NULL;
    IDirect3DVolume8 *slice = NULL;
    D3DDISPLAYMODE mode;
    D3DPRESENT_PARAMETERS present = {.Windowed = TRUE,
        .BackBufferWidth = 8,
        .BackBufferHeight = 8,
        .BackBufferCount = 1,
        .SwapEffect = D3DSWAPEFFECT_DISCARD,
        .hDeviceWindow = window};
    struct {
        IDirect3DDevice8 *value;
        DWORD guard;
    } out = {(IDirect3DDevice8 *)(UINT_PTR)1, GUARD};
    struct {
        D3DSURFACE_DESC value;
        DWORD guard;
    } surface = {{0}, GUARD};
    struct {
        D3DVOLUME_DESC value;
        DWORD guard;
    } depth = {{0}, GUARD};
    struct {
        D3DVERTEXBUFFER_DESC value;
        DWORD guard;
    } vertices = {{0}, GUARD};
    struct {
        D3DINDEXBUFFER_DESC value;
        DWORD guard;
    } indices = {{0}, GUARD};
    HRESULT hr;
    printf("SDK=%u factory=%p\n", sdk, (void *)api);
    CHECK(api);
    ID(api, IDirect3D8);
    CALL(IDirect3D8_GetAdapterDisplayMode(api, 0, &mode));
    present.BackBufferFormat = mode.Format;
    D3DPRESENT_PARAMETERS bad = present;
    hr = IDirect3D8_CreateDevice(
        api, ~0u, D3DDEVTYPE_HAL, window, D3DCREATE_SOFTWARE_VERTEXPROCESSING, &bad, &out.value);
    printf("invalid adapter hr=%08lx output=%p guard=%08lx\n", (unsigned long)hr, (void *)out.value, out.guard);
    CHECK(FAILED(hr) && out.guard == GUARD);
    CALL(IDirect3D8_CreateDevice(
        api, 0, D3DDEVTYPE_HAL, window, D3DCREATE_SOFTWARE_VERTEXPROCESSING, &present, &device));
    ID(device, IDirect3DDevice8);
    CALL(IDirect3DDevice8_CreateVertexBuffer(device, 96, 0, D3DFVF_XYZ, D3DPOOL_MANAGED, &vb));
    ID(vb, IDirect3DVertexBuffer8);
    ID(vb, IDirect3DResource8);
    CALL(IDirect3DVertexBuffer8_GetDesc(vb, &vertices.value));
    CHECK(vertices.guard == GUARD && vertices.value.Size == 96);
    CALL(IDirect3DDevice8_CreateIndexBuffer(device, 12, 0, D3DFMT_INDEX16, D3DPOOL_MANAGED, &ib));
    ID(ib, IDirect3DIndexBuffer8);
    CALL(IDirect3DIndexBuffer8_GetDesc(ib, &indices.value));
    CHECK(indices.guard == GUARD && indices.value.Size == 12);
    CALL(IDirect3DDevice8_CreateTexture(device, 8, 8, 1, 0, D3DFMT_A8R8G8B8, D3DPOOL_MANAGED, &tex));
    ID(tex, IDirect3DTexture8);
    ID(tex, IDirect3DBaseTexture8);
    CALL(IDirect3DTexture8_GetSurfaceLevel(tex, 0, &level));
    ID(level, IDirect3DSurface8);
    CALL(IDirect3DSurface8_GetDesc(level, &surface.value));
    CHECK(surface.guard == GUARD && surface.value.Width == 8);
    CALL(IDirect3DDevice8_CreateCubeTexture(device, 8, 1, 0, D3DFMT_A8R8G8B8, D3DPOOL_MANAGED, &cube));
    ID(cube, IDirect3DCubeTexture8);
    CALL(IDirect3DCubeTexture8_GetCubeMapSurface(cube, D3DCUBEMAP_FACE_POSITIVE_X, 0, &face));
    ID(face, IDirect3DSurface8);
    CALL(IDirect3DSurface8_GetDesc(face, &surface.value));
    CHECK(surface.guard == GUARD && surface.value.Height == 8);
    CALL(
        IDirect3DDevice8_CreateVolumeTexture(device, 8, 8, 2, 1, 0, D3DFMT_A8R8G8B8, D3DPOOL_MANAGED, &volume));
    ID(volume, IDirect3DVolumeTexture8);
    CALL(IDirect3DVolumeTexture8_GetVolumeLevel(volume, 0, &slice));
    ID(slice, IDirect3DVolume8);
    CALL(IDirect3DVolume8_GetDesc(slice, &depth.value));
    CHECK(depth.guard == GUARD && depth.value.Depth == 2);
done:
    RELEASE(slice);
    RELEASE(volume);
    RELEASE(face);
    RELEASE(cube);
    RELEASE(level);
    RELEASE(tex);
    RELEASE(ib);
    RELEASE(vb);
    RELEASE(device);
    RELEASE(api);
    FreeLibrary(dll);
    return hr;
}
#else
static HRESULT match9(HWND window)
{
    IDirect3D9Ex *api = NULL;
    IDXGIFactory *factory = NULL;
    IDXGIAdapter *adapter = NULL;
    IDXGIOutput *output = NULL;
    IDirect3DDevice9Ex *device = NULL;
    D3DPRESENT_PARAMETERS params = {.Windowed = TRUE,
        .BackBufferWidth = 8,
        .BackBufferHeight = 8,
        .BackBufferCount = 1,
        .SwapEffect = D3DSWAPEFFECT_DISCARD,
        .hDeviceWindow = window};
    struct {
        IDirect3DDevice9Ex *value;
        DWORD guard;
    } out = {(IDirect3DDevice9Ex *)(UINT_PTR)1, GUARD};
    HRESULT hr;
    CALL(Direct3DCreate9Ex(D3D_SDK_VERSION, &api));
    ID(api, IDirect3D9);
    CALL(CreateDXGIFactory(&IID_IDXGIFactory, (void **)&factory));
    UINT n = IDirect3D9Ex_GetAdapterCount(api);
    D3DPRESENT_PARAMETERS bad = params;
    hr = IDirect3D9Ex_CreateDeviceEx(
        api, n, D3DDEVTYPE_HAL, window, D3DCREATE_SOFTWARE_VERTEXPROCESSING, &bad, NULL, &out.value);
    printf("invalid adapter hr=%08lx output=%p guard=%08lx\n", (unsigned long)hr, (void *)out.value, out.guard);
    CHECK(FAILED(hr) && out.guard == GUARD);
    CHECK(n >= 2);
    for (UINT i = 0; i < n; ++i) {
        LUID luid;
        HMONITOR monitor = IDirect3D9Ex_GetAdapterMonitor(api, i);
        BOOL found = FALSE;
        CALL(IDirect3D9Ex_GetAdapterLUID(api, i, &luid));
        for (UINT j = 0; !found; ++j) {
            DXGI_ADAPTER_DESC desc;
            CALL(IDXGIFactory_EnumAdapters(factory, j, &adapter));
            CALL(IDXGIAdapter_GetDesc(adapter, &desc));
            if (desc.AdapterLuid.HighPart == luid.HighPart && desc.AdapterLuid.LowPart == luid.LowPart) {
                for (UINT k = 0; !found; ++k) {
                    hr = IDXGIAdapter_EnumOutputs(adapter, k, &output);
                    if (hr == DXGI_ERROR_NOT_FOUND)
                        break;
                    CHECK(SUCCEEDED(hr));
                    DXGI_OUTPUT_DESC screen;
                    CALL(IDXGIOutput_GetDesc(output, &screen));
                    found = monitor && monitor == screen.Monitor;
                    if (found)
                        printf(
                            "D3D9 ordinal=%u DXGI adapter=%u output=%u monitor=%p\n", i, j, k, (void *)monitor);
                    RELEASE(output);
                    output = NULL;
                }
            }
            RELEASE(adapter);
            adapter = NULL;
        }
    }
    CALL(IDirect3D9Ex_CreateDeviceEx(
        api, 1, D3DDEVTYPE_HAL, window, D3DCREATE_SOFTWARE_VERTEXPROCESSING, &params, NULL, &device));
    ID(device, IDirect3DDevice9);
    D3DDEVICE_CREATION_PARAMETERS creation;
    CALL(IDirect3DDevice9Ex_GetCreationParameters(device, &creation));
    CHECK(creation.AdapterOrdinal == 1);
done:
    RELEASE(device);
    RELEASE(output);
    RELEASE(adapter);
    RELEASE(factory);
    RELEASE(api);
    return hr;
}
#endif

int main(void)
{
    HWND window = CreateWindowW(
        L"STATIC", L"RingDX identity trace", WS_POPUP, 0, 0, 32, 32, NULL, NULL, GetModuleHandleW(NULL), NULL);
    if (!window)
        return 1;
    printf("pointer bits=%u\n", (unsigned)(8 * sizeof(void *)));
#if API == 8
    HRESULT baseline = sdk8(window, 120), installed = sdk8(window, 220);
    int failed = FAILED(baseline) || FAILED(installed);
#else
    int failed = FAILED(match9(window));
#endif
    DestroyWindow(window);
    return failed;
}
