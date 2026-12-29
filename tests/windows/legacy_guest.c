// R09.01 and R11.01. Link with -lddraw -ldxguid -luuid -luser32.
// Each device generation and the read-only output run in separate processes.
#include "guest_trace.h"
#include <ddraw.h>
#include <d3d.h>

static HRESULT WINAPI depth(DDPIXELFORMAT *format, void *ctx)
{
    unsigned *calls = ctx;
    ++*calls;
    printf("depth size=%lu flags=%08lx bits=%lu\n", format->dwSize, format->dwFlags,
           format->dwZBufferBitDepth);
    if (format->dwSize != sizeof(*format) || !(format->dwFlags & DDPF_ZBUFFER))
        *calls = 99;
    return D3DENUMRET_CANCEL;
}
static HRESULT WINAPI color(DDSURFACEDESC *desc, void *ctx)
{
    unsigned *calls = ctx;
    ++*calls;
    printf("v1 texture size=%lu format=%lu flags=%08lx\n", desc->dwSize, desc->ddpfPixelFormat.dwSize,
           desc->ddpfPixelFormat.dwFlags);
    if (desc->dwSize != sizeof(*desc) || desc->ddpfPixelFormat.dwSize != sizeof(DDPIXELFORMAT))
        *calls = 99;
    return D3DENUMRET_CANCEL;
}
static HRESULT buffers(IDirect3D3 *api)
{
    const struct
    {
        DWORD fvf, stride;
    } rows[] = {{D3DFVF_XYZ, 12},
                {D3DFVF_XYZRHW | D3DFVF_DIFFUSE, 20},
                {D3DFVF_TLVERTEX, 32},
                {D3DFVF_XYZ | D3DFVF_DIFFUSE | D3DFVF_TEX2, 32}};
    HRESULT hr = S_OK;
    IDirect3DVertexBuffer *buffer = NULL;
    D3DVERTEXBUFFERDESC d = {.dwSize = sizeof(d), .dwCaps = D3DVBCAPS_SYSTEMMEMORY, .dwNumVertices = 7};
    BOOL locked = FALSE;
    for (unsigned i = 0; i < ARRAYSIZE(rows); ++i)
    {
        d.dwFVF = rows[i].fvf;
        for (unsigned bad = 0; bad < 2; ++bad)
        {
            D3DVERTEXBUFFERDESC invalid = d;
            if (bad)
                invalid.dwCaps |= 0x20;
            else
                invalid.dwSize -= 4;
            hr = IDirect3D3_CreateVertexBuffer(api, &invalid, &buffer, 0, NULL);
            printf("invalid size=%lu caps=%08lx hr=%08lx output=%p\n", invalid.dwSize, invalid.dwCaps,
                   (ULONG)hr, (void *)buffer);
            CHECK(FAILED(hr) && buffer == NULL);
        }
        struct
        {
            DWORD length, guard;
        } out = {0xfaceb00c, GUARD};
        void *bytes = NULL;
        CALL(IDirect3D3_CreateVertexBuffer(api, &d, &buffer, 0, NULL));
        CALL(IDirect3DVertexBuffer_Lock(buffer, DDLOCK_WAIT | DDLOCK_WRITEONLY, &bytes, &out.length));
        locked = TRUE;
        printf("fvf=%08lx vertices=%lu bytes=%lu guard=%08lx\n", d.dwFVF, d.dwNumVertices, out.length,
               out.guard);
        CHECK(bytes && out.length == rows[i].stride * d.dwNumVertices && out.guard == GUARD);
        memset(bytes, 0, out.length);
        locked = FALSE;
        CALL(IDirect3DVertexBuffer_Unlock(buffer));
        DROP(buffer);
    }
done:
    if (locked)
        IDirect3DVertexBuffer_Unlock(buffer);
    DROP(buffer);
    return hr;
}
static HRESULT v3(IDirectDraw *dd, IDirectDrawSurface *target)
{
    HRESULT hr;
    IDirect3D3 *api = NULL;
    IDirect3DDevice3 *dev = NULL;
    IDirectDrawSurface4 *target4 = NULL;
    IDirectDrawSurface *surface = NULL;
    IDirect3DTexture2 *texture = NULL, *copy = NULL;
    IUnknown *a = NULL, *b = NULL;
    unsigned count = 0;
    DDSURFACEDESC d = {.dwSize = sizeof(d),
                       .dwFlags = DDSD_CAPS | DDSD_WIDTH | DDSD_HEIGHT | DDSD_PIXELFORMAT,
                       .dwWidth = 8,
                       .dwHeight = 8,
                       .ddsCaps = {.dwCaps = DDSCAPS_TEXTURE | DDSCAPS_SYSTEMMEMORY},
                       .ddpfPixelFormat = {.dwSize = sizeof(DDPIXELFORMAT),
                                           .dwFlags = DDPF_RGB,
                                           .dwRGBBitCount = 32,
                                           .dwRBitMask = 0xff0000,
                                           .dwGBitMask = 0xff00,
                                           .dwBBitMask = 0xff}};
    CALL(IDirectDraw_QueryInterface(dd, &IID_IDirect3D3, (void **)&api));
    CALL(IDirectDrawSurface_QueryInterface(target, &IID_IDirectDrawSurface4, (void **)&target4));
    CALL(IDirect3D3_CreateDevice(api, &IID_IDirect3DRGBDevice, target4, &dev, NULL));
    CALL(buffers(api));
    CALL(IDirect3D3_EnumZBufferFormats(api, &IID_IDirect3DRGBDevice, depth, &count));
    CHECK(count == 1);
    CALL(IDirectDraw_CreateSurface(dd, &d, &surface, NULL));
    CALL(IDirectDrawSurface_QueryInterface(surface, &IID_IDirect3DTexture2, (void **)&texture));
    CALL(IDirect3DTexture2_QueryInterface(texture, &IID_IUnknown, (void **)&a));
    CALL(IDirect3DDevice3_SetTexture(dev, 0, texture));
    CALL(IDirect3DDevice3_GetTexture(dev, 0, &copy));
    CHECK(copy != NULL);
    CALL(IDirect3DDevice3_SetTexture(dev, 0, NULL));
    DROP(texture);
    DROP(surface);
    CALL(IDirect3DTexture2_QueryInterface(copy, &IID_IUnknown, (void **)&b));
    CHECK(a == b);
    DROP(a);
    DROP(b);
    ULONG add = IDirect3DTexture2_AddRef(copy);
    ULONG remove = IDirect3DTexture2_Release(copy);
    ULONG final = IDirect3DTexture2_Release(copy);
    copy = NULL;
    printf("Texture2 add=%lu remove=%lu release=%lu\n", add, remove, final);
    CHECK(add == remove + 1 && remove == final + 1);
done:
    DROP(a);
    DROP(b);
    DROP(copy);
    DROP(texture);
    DROP(surface);
    DROP(dev);
    DROP(target4);
    DROP(api);
    return hr;
}
static HRESULT v1(IDirectDraw *dd, IDirectDrawSurface *target, BOOL readonly)
{
    HRESULT hr;
    IDirect3D *api = NULL, *parent = NULL;
    IDirect3DDevice *dev = NULL;
    IUnknown *a = NULL, *b = NULL;
    unsigned count = 0;
    DWORD previous = 0;
    D3DDEVICEDESC hal = {.dwSize = sizeof(hal)};
    D3DDEVICEDESC *rgb = VirtualAlloc(NULL, sizeof(*rgb), MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(rgb);
    rgb->dwSize = sizeof(*rgb);
    CALL(IDirectDraw_QueryInterface(dd, &IID_IDirect3D, (void **)&api));
    CALL(IDirectDrawSurface_QueryInterface(target, &IID_IDirect3DRGBDevice, (void **)&dev));
    CALL(IDirect3DDevice_GetDirect3D(dev, &parent));
    CALL(IDirect3D_QueryInterface(api, &IID_IUnknown, (void **)&a));
    CALL(IDirect3D_QueryInterface(parent, &IID_IUnknown, (void **)&b));
    CHECK(a == b);
    CALL(IDirect3DDevice_EnumTextureFormats(dev, color, &count));
    CHECK(count == 1);
    CALL(IDirect3DDevice_GetCaps(dev, &hal, rgb));
    printf("caps size=%lu flags=%08lx\n", rgb->dwSize, rgb->dwFlags);
    if (readonly)
    {
        memset(rgb, 0xa5, sizeof(*rgb));
        rgb->dwSize = sizeof(*rgb);
        D3DDEVICEDESC before = *rgb;
        CHECK(VirtualProtect(rgb, sizeof(*rgb), PAGE_READONLY, &previous));
        printf("read-only output begin\n");
        hr = IDirect3DDevice_GetCaps(dev, &hal, rgb);
        printf("read-only output returned hr=%08lx\n", (ULONG)hr);
        CHECK(FAILED(hr) && memcmp(rgb, &before, sizeof(before)) == 0);
        hr = S_OK;
    }
done:
    if (rgb)
        VirtualFree(rgb, 0, MEM_RELEASE);
    DROP(a);
    DROP(b);
    DROP(parent);
    DROP(dev);
    DROP(api);
    return hr;
}
int main(int argc, char **argv)
{
    trace_start();
    if (argc == 1)
    {
        DWORD first = run_case(1), third = run_case(3), read_only = run_case(2);
        return first || third || read_only;
    }
    unsigned mode = (unsigned)atoi(argv[1]);
    HWND w = CreateWindowW(L"STATIC", L"legacy guest", WS_OVERLAPPEDWINDOW, 0, 0, 64, 64, NULL, NULL,
                           GetModuleHandleW(NULL), NULL);
    HRESULT hr = E_FAIL;
    IDirectDraw *dd = NULL;
    IDirectDrawSurface *target = NULL;
    DDSURFACEDESC d = {
        .dwSize = sizeof(d),
        .dwFlags = DDSD_CAPS | DDSD_WIDTH | DDSD_HEIGHT,
        .dwWidth = 32,
        .dwHeight = 32,
        .ddsCaps = {.dwCaps = DDSCAPS_3DDEVICE | DDSCAPS_OFFSCREENPLAIN | DDSCAPS_SYSTEMMEMORY}};
    CHECK(w && mode >= 1 && mode <= 3);
    CALL(DirectDrawCreate(NULL, &dd, NULL));
    CALL(IDirectDraw_SetCooperativeLevel(dd, w, DDSCL_NORMAL));
    CALL(IDirectDraw_CreateSurface(dd, &d, &target, NULL));
    CALL(mode == 3 ? v3(dd, target) : v1(dd, target, mode == 2));
done:
    DROP(target);
    DROP(dd);
    if (w)
        DestroyWindow(w);
    return FAILED(hr);
}
