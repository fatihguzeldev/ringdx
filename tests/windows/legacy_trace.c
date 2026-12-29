// In a Windows shell with Zig 0.14.1, run from the checkout root:
// zig cc -target x86-windows-gnu tests/windows/legacy_trace.c -o legacy32.exe -lddraw -ldxguid -luuid -luser32
// zig cc -target x86_64-windows-gnu tests/windows/legacy_trace.c -o legacy64.exe -lddraw -ldxguid -luuid -luser32
// .\legacy32.exe > legacy32.log 2>&1
// .\legacy64.exe > legacy64.log 2>&1
// Capture both logs on the same desktop. HRESULTs in the QI and opcode
// matrices are observations. Missing prerequisites fail that section.
#define COBJMACROS
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <ddraw.h>
#include <d3d.h>
#include <stddef.h>
#include <stdio.h>
#include <string.h>

#define OBSERVE(expr) trace(#expr, (expr))
#define REQUIRE(expr)                                                                                          \
    do {                                                                                                       \
        hr = OBSERVE(expr);                                                                                    \
        if (FAILED(hr))                                                                                        \
            goto done;                                                                                         \
    } while (0)
#define RELEASE(p)                                                                                             \
    do {                                                                                                       \
        if (p)                                                                                                 \
            IUnknown_Release((IUnknown *)(p));                                                                 \
    } while (0)

static HRESULT trace(const char *call, HRESULT hr)
{
    printf("%s hr=%08lx\n", call, (unsigned long)hr);
    return hr;
}

static void probe(IUnknown *object, const char *name, REFIID iid, const char *view)
{
    IUnknown *id = NULL, *alias = NULL, *result = (IUnknown *)(UINT_PTR)1;
    HRESULT hr = IUnknown_QueryInterface(object, iid, (void **)&result);
    printf("%s -> %s hr=%08lx output=%s", name, view, (unsigned long)hr,
        !result ? "null" : (result == (IUnknown *)(UINT_PTR)1 ? "unchanged" : "set"));
    if (SUCCEEDED(hr) && result && result != (IUnknown *)(UINT_PTR)1) {
        HRESULT a = IUnknown_QueryInterface(object, &IID_IUnknown, (void **)&id);
        HRESULT b = IUnknown_QueryInterface(result, &IID_IUnknown, (void **)&alias);
        printf(" identity=%d", SUCCEEDED(a) && SUCCEEDED(b) && id && id == alias);
        RELEASE(alias);
        RELEASE(id);
        ULONG refs = IUnknown_AddRef(result);
        ULONG after = IUnknown_Release(result);
        printf(" add=%lu remove=%lu release=%lu", refs, after, IUnknown_Release(result));
    }
    puts("");
}
#define QI(p, type) probe((IUnknown *)(p), #p, &IID_##type, #type)

static void base_identity(IUnknown *p, const char *name)
{
    const GUID missing = {0xbad0bad0, 0x1234, 0x5678, {9, 8, 7, 6, 5, 4, 3, 2}};
    probe(p, name, &IID_IUnknown, "IUnknown");
    probe(p, name, &missing, "missing");
}

static HRESULT WINAPI first_old(DDSURFACEDESC *desc, void *context)
{
    ++*(unsigned *)context;
    printf("v1 format size=%lu flags=%08lx\n", desc->dwSize, desc->ddpfPixelFormat.dwFlags);
    return D3DENUMRET_CANCEL;
}

static HRESULT WINAPI first_format(DDPIXELFORMAT *fmt, void *context)
{
    ++*(unsigned *)context;
    printf("v7 format size=%lu flags=%08lx bits=%lu\n", fmt->dwSize, fmt->dwFlags, fmt->dwRGBBitCount);
    return D3DENUMRET_CANCEL;
}

static HRESULT views7(HWND window)
{
    IDirectDraw7 *dd = NULL;
    IDirectDrawSurface7 *target = NULL;
    IDirect3D7 *factory = NULL;
    IDirect3DDevice7 *device = NULL;
    DDSURFACEDESC2 desc = {.dwSize = sizeof(desc),
        .dwFlags = DDSD_WIDTH | DDSD_HEIGHT | DDSD_CAPS,
        .dwWidth = 32,
        .dwHeight = 32,
        .ddsCaps = {.dwCaps = DDSCAPS_3DDEVICE | DDSCAPS_OFFSCREENPLAIN | DDSCAPS_SYSTEMMEMORY}};
    D3DDEVICEDESC7 caps = {0};
    HRESULT hr;
    unsigned depth = 0, tex = 0;
    REQUIRE(DirectDrawCreateEx(NULL, (void **)&dd, &IID_IDirectDraw7, NULL));
    REQUIRE(IDirectDraw7_SetCooperativeLevel(dd, window, DDSCL_NORMAL));
    REQUIRE(IDirectDraw7_CreateSurface(dd, &desc, &target, NULL));
    REQUIRE(IDirectDraw7_QueryInterface(dd, &IID_IDirect3D7, (void **)&factory));
    QI(dd, IDirectDraw);
    QI(dd, IDirect3D3);
    QI(factory, IDirect3D);
    QI(factory, IDirect3D2);
    QI(factory, IDirect3D3);
    QI(target, IDirectDrawSurface4);
    QI(target, IDirect3DRGBDevice);
    REQUIRE(IDirect3D7_CreateDevice(factory, &IID_IDirect3DRGBDevice, target, &device));
    QI(device, IDirect3DDevice);
    QI(device, IDirect3DDevice2);
    QI(device, IDirect3DDevice3);
    QI(device, IDirect3DDevice7);
    REQUIRE(IDirect3DDevice7_GetCaps(device, &caps));
    printf("v7 caps=%08lx texture=%lux%lu fvf=%08lx\n", caps.dwDevCaps, caps.dwMaxTextureWidth,
        caps.dwMaxTextureHeight, caps.dwFVFCaps);
    REQUIRE(IDirect3DDevice7_EnumTextureFormats(device, first_format, &tex));
    REQUIRE(IDirect3D7_EnumZBufferFormats(factory, &IID_IDirect3DRGBDevice, first_format, &depth));
    printf("v7 calls texture=%u depth=%u\n", tex, depth);
    if (tex != 1 || depth != 1)
        hr = E_FAIL;
done:
    RELEASE(device);
    RELEASE(factory);
    RELEASE(target);
    RELEASE(dd);
    return hr;
}

static HRESULT sprite(IDirectDrawSurface *target)
{
    DDSURFACEDESC d = {.dwSize = sizeof(d)};
    DDCOLORKEY key = {0, 0};
    RECT src = {0, 0, 31, 32}, dst = {1, 0, 32, 32};
    DWORD saved[32][32];
    unsigned changed = 0, preserved = 0, mismatch = 0;
    HRESULT hr;
    REQUIRE(IDirectDrawSurface_Lock(target, NULL, &d, DDLOCK_WAIT | DDLOCK_READONLY, NULL));
    for (int y = 0; y < 32; ++y)
        memcpy(saved[y], (BYTE *)d.lpSurface + y * d.lPitch, 128);
    REQUIRE(IDirectDrawSurface_Unlock(target, d.lpSurface));
    REQUIRE(IDirectDrawSurface_SetColorKey(target, DDCKEY_SRCBLT, &key));
    REQUIRE(IDirectDrawSurface_Blt(target, &dst, target, &src, DDBLT_WAIT | DDBLT_KEYSRC, NULL));
    REQUIRE(IDirectDrawSurface_Lock(target, NULL, &d, DDLOCK_WAIT | DDLOCK_READONLY, NULL));
    for (int y = 0; y < 32; ++y) {
        const DWORD *line = (const DWORD *)((BYTE *)d.lpSurface + y * d.lPitch);
        for (int x = 0; x < 32; ++x) {
            DWORD original = saved[y][x] & 0xffffff;
            DWORD prior = x ? saved[y][x - 1] & 0xffffff : 0;
            if (x && prior && original != prior)
                ++changed;
            if (x && !prior && original)
                ++preserved;
            if ((line[x] & 0xffffff) != (prior ? prior : original))
                ++mismatch;
        }
    }
    REQUIRE(IDirectDrawSurface_Unlock(target, d.lpSurface));
    printf("self-blit changed=%u preserved=%u mismatches=%u\n", changed, preserved, mismatch);
    if (!changed || !preserved || mismatch)
        hr = E_FAIL;
done:
    return hr;
}

static HRESULT stream(IDirect3DDevice *device, IDirect3DViewport *view)
{
    struct Program {
        D3DTLVERTEX v[3];
        D3DINSTRUCTION load;
        D3DMATRIXLOAD move;
        D3DINSTRUCTION multiply;
        D3DMATRIXMULTIPLY product;
        D3DINSTRUCTION world;
        D3DSTATE transform;
        D3DINSTRUCTION light;
        D3DSTATE ambient;
        D3DINSTRUCTION state;
        D3DSTATE draw[2];
        D3DINSTRUCTION process;
        D3DPROCESSVERTICES copy;
        D3DINSTRUCTION points;
        D3DPOINT point;
        D3DINSTRUCTION lines;
        D3DLINE line;
        D3DINSTRUCTION triangles;
        D3DTRIANGLE triangle;
        D3DINSTRUCTION status;
        D3DSTATUS value;
        D3DINSTRUCTION branch;
        D3DBRANCH skip;
        D3DINSTRUCTION skipped;
        D3DSTATUS poison;
        D3DINSTRUCTION exit;
    } p = {.v = {{.sx = 4, .sy = 4, .sz = 0.5f, .rhw = 1, .color = 0xff204060},
               {.sx = 27, .sy = 4, .sz = 0.5f, .rhw = 1, .color = 0xff204060},
               {.sx = 4, .sy = 27, .sz = 0.5f, .rhw = 1, .color = 0xff204060}},
        .load = {D3DOP_MATRIXLOAD, sizeof(D3DMATRIXLOAD), 1},
        .multiply = {D3DOP_MATRIXMULTIPLY, sizeof(D3DMATRIXMULTIPLY), 1},
        .world = {D3DOP_STATETRANSFORM, sizeof(D3DSTATE), 1},
        .transform = {.dtstTransformStateType = D3DTRANSFORMSTATE_WORLD},
        .light = {D3DOP_STATELIGHT, sizeof(D3DSTATE), 1},
        .ambient = {.dlstLightStateType = D3DLIGHTSTATE_AMBIENT, .dwArg = {0xff102030}},
        .state = {D3DOP_STATERENDER, sizeof(D3DSTATE), 2},
        .draw = {{.drstRenderStateType = D3DRENDERSTATE_CULLMODE, .dwArg = {D3DCULL_NONE}},
            {.drstRenderStateType = D3DRENDERSTATE_ZENABLE, .dwArg = {FALSE}}},
        .process = {D3DOP_PROCESSVERTICES, sizeof(D3DPROCESSVERTICES), 1},
        .copy = {.dwFlags = D3DPROCESSVERTICES_COPY, .dwCount = 3},
        .points = {D3DOP_POINT, sizeof(D3DPOINT), 1},
        .point = {.wCount = 1, .wFirst = 0},
        .lines = {D3DOP_LINE, sizeof(D3DLINE), 1},
        .line = {.v1 = 0, .v2 = 1},
        .triangles = {D3DOP_TRIANGLE, sizeof(D3DTRIANGLE), 1},
        .triangle = {.v1 = 0, .v2 = 1, .v3 = 2, .wFlags = D3DTRIFLAG_START},
        .status = {D3DOP_SETSTATUS, sizeof(D3DSTATUS), 1},
        .value = {.dwFlags = D3DSETSTATUS_STATUS, .dwStatus = 0x55},
        .branch = {D3DOP_BRANCHFORWARD, sizeof(D3DBRANCH), 1},
        .skip = {.dwMask = 0xff,
            .dwValue = 0x55,
            .dwOffset = offsetof(struct Program, exit) - offsetof(struct Program, branch)},
        .skipped = {D3DOP_SETSTATUS, sizeof(D3DSTATUS), 1},
        .poison = {.dwFlags = D3DSETSTATUS_STATUS, .dwStatus = 0xbad},
        .exit = {D3DOP_EXIT, 0, 0}};
    IDirect3DExecuteBuffer *buffer = NULL;
    D3DEXECUTEBUFFERDESC desc = {.dwSize = sizeof(desc),
        .dwFlags = D3DDEB_BUFSIZE | D3DDEB_CAPS,
        .dwCaps = D3DDEBCAPS_SYSTEMMEMORY,
        .dwBufferSize = sizeof(p)};
    D3DEXECUTEBUFFERDESC lock = {.dwSize = sizeof(lock)};
    D3DEXECUTEDATA data = {.dwSize = sizeof(data),
        .dwVertexCount = 3,
        .dwInstructionOffset = offsetof(struct Program, load),
        .dwInstructionLength = sizeof(p) - offsetof(struct Program, load)};
    D3DMATRIXHANDLE m[4] = {0};
    D3DMATRIX a = {._11 = 1, ._22 = 1, ._33 = 1, ._44 = 1, ._41 = 3},
              b = {._11 = 2, ._22 = 1, ._33 = 1, ._44 = 1}, out;
    D3DRECT pick = {.x1 = 7, .y1 = 7, .x2 = 9, .y2 = 9};
    DWORD hits = 0;
    HRESULT hr;
    int created = 0;
    BOOL scene = FALSE;
    for (; created < 4; ++created)
        REQUIRE(IDirect3DDevice_CreateMatrix(device, &m[created]));
    REQUIRE(IDirect3DDevice_SetMatrix(device, m[0], &a));
    REQUIRE(IDirect3DDevice_SetMatrix(device, m[1], &b));
    p.move = (D3DMATRIXLOAD){m[2], m[0]};
    p.product = (D3DMATRIXMULTIPLY){m[3], m[2], m[1]};
    p.transform.dwArg[0] = m[3];
    REQUIRE(IDirect3DDevice_CreateExecuteBuffer(device, &desc, &buffer, NULL));
    REQUIRE(IDirect3DExecuteBuffer_Lock(buffer, &lock));
    memcpy(lock.lpData, &p, sizeof(p));
    REQUIRE(IDirect3DExecuteBuffer_Unlock(buffer));
    REQUIRE(IDirect3DExecuteBuffer_SetExecuteData(buffer, &data));
    REQUIRE(IDirect3DDevice_BeginScene(device));
    scene = TRUE;
    REQUIRE(IDirect3DDevice_Execute(device, buffer, view, D3DEXECUTE_UNCLIPPED));
    scene = FALSE;
    REQUIRE(IDirect3DDevice_EndScene(device));
    REQUIRE(IDirect3DExecuteBuffer_GetExecuteData(buffer, &data));
    REQUIRE(IDirect3DDevice_GetMatrix(device, m[3], &out));
    printf("status=%08lx matrix11=%g matrix41=%g\n", data.dsStatus.dwStatus, out._11, out._41);
    if (SUCCEEDED(OBSERVE(IDirect3DDevice_Pick(device, buffer, view, D3DEXECUTE_UNCLIPPED, &pick)))) {
        OBSERVE(IDirect3DDevice_GetPickRecords(device, &hits, NULL));
        printf("pick records=%lu\n", hits);
    }
done:
    if (scene)
        IDirect3DDevice_EndScene(device);
    RELEASE(buffer);
    while (created)
        IDirect3DDevice_DeleteMatrix(device, m[--created]);
    return hr;
}

// Keep the obsolete span and texture load out of the drawing stream. A
// provider rejecting one opcode must not hide the earlier raster results.
static HRESULT texture_load(IDirectDraw *dd, IDirect3DDevice *device, IDirect3DViewport *view)
{
    IDirectDrawSurface *surfaces[2] = {0};
    IDirect3DTexture *textures[2] = {0};
    IDirect3DExecuteBuffer *buffer = NULL;
    DDSURFACEDESC texture = {.dwSize = sizeof(texture),
        .dwWidth = 4,
        .dwHeight = 4,
        .dwFlags = DDSD_WIDTH | DDSD_HEIGHT | DDSD_PIXELFORMAT | DDSD_CAPS,
        .ddsCaps = {.dwCaps = DDSCAPS_TEXTURE | DDSCAPS_SYSTEMMEMORY},
        .ddpfPixelFormat = {.dwSize = sizeof(DDPIXELFORMAT),
            .dwFlags = DDPF_RGB,
            .dwRGBBitCount = 32,
            .dwRBitMask = 0xff0000,
            .dwGBitMask = 0xff00,
            .dwBBitMask = 0xff}};
    D3DTEXTUREHANDLE handles[2];
    DDSURFACEDESC pixels = {.dwSize = sizeof(pixels)};
    struct Packet {
        D3DINSTRUCTION load;
        D3DTEXTURELOAD pair;
        D3DINSTRUCTION first_exit;
        D3DINSTRUCTION spans;
        D3DSPAN span;
        D3DINSTRUCTION second_exit;
    } p = {.load = {D3DOP_TEXTURELOAD, sizeof(D3DTEXTURELOAD), 1},
        .first_exit = {D3DOP_EXIT, 0, 0},
        .spans = {D3DOP_SPAN, sizeof(D3DSPAN), 1},
        .span = {1, 0},
        .second_exit = {D3DOP_EXIT, 0, 0}};
    D3DEXECUTEBUFFERDESC desc = {.dwSize = sizeof(desc),
        .dwFlags = D3DDEB_BUFSIZE | D3DDEB_CAPS,
        .dwCaps = D3DDEBCAPS_SYSTEMMEMORY,
        .dwBufferSize = sizeof(p)};
    D3DEXECUTEBUFFERDESC lock = {.dwSize = sizeof(lock)};
    D3DEXECUTEDATA data = {.dwSize = sizeof(data), .dwInstructionLength = offsetof(struct Packet, spans)};
    HRESULT hr;
    BOOL scene = FALSE;
    for (int i = 0; i < 2; ++i) {
        REQUIRE(IDirectDraw_CreateSurface(dd, &texture, &surfaces[i], NULL));
        REQUIRE(IDirectDrawSurface_Lock(surfaces[i], NULL, &pixels, DDLOCK_WAIT, NULL));
        for (int y = 0; y < 4; ++y)
            memset((BYTE *)pixels.lpSurface + y * pixels.lPitch, i ? 0x67 : 0, 16);
        REQUIRE(IDirectDrawSurface_Unlock(surfaces[i], pixels.lpSurface));
        REQUIRE(IDirectDrawSurface_QueryInterface(surfaces[i], &IID_IDirect3DTexture, (void **)&textures[i]));
        REQUIRE(IDirect3DTexture_GetHandle(textures[i], device, &handles[i]));
    }
    p.pair = (D3DTEXTURELOAD){handles[0], handles[1]};
    REQUIRE(IDirect3DDevice_CreateExecuteBuffer(device, &desc, &buffer, NULL));
    REQUIRE(IDirect3DExecuteBuffer_Lock(buffer, &lock));
    memcpy(lock.lpData, &p, sizeof(p));
    REQUIRE(IDirect3DExecuteBuffer_Unlock(buffer));
    REQUIRE(IDirect3DDevice_BeginScene(device));
    scene = TRUE;
    for (int i = 0; i < 2; ++i) {
        printf("opcode=%d\n", i ? D3DOP_SPAN : D3DOP_TEXTURELOAD);
        if (SUCCEEDED(OBSERVE(IDirect3DExecuteBuffer_SetExecuteData(buffer, &data)))) {
            OBSERVE(IDirect3DDevice_Execute(device, buffer, view, D3DEXECUTE_UNCLIPPED));
        }
        data.dwInstructionOffset = offsetof(struct Packet, spans);
        data.dwInstructionLength = sizeof(p) - data.dwInstructionOffset;
    }
    scene = FALSE;
    REQUIRE(IDirect3DDevice_EndScene(device));
    REQUIRE(IDirectDrawSurface_Lock(surfaces[0], NULL, &pixels, DDLOCK_WAIT | DDLOCK_READONLY, NULL));
    unsigned matching = 0;
    for (int y = 0; y < 4; ++y)
        for (int x = 0; x < 4; ++x)
            matching += ((((DWORD *)((BYTE *)pixels.lpSurface + y * pixels.lPitch))[x] & 0xffffff) == 0x676767);
    REQUIRE(IDirectDrawSurface_Unlock(surfaces[0], pixels.lpSurface));
    printf("texture-load matching=%u/16\n", matching);
done:
    if (scene)
        IDirect3DDevice_EndScene(device);
    RELEASE(buffer);
    for (int i = 0; i < 2; ++i) {
        RELEASE(textures[i]);
        RELEASE(surfaces[i]);
    }
    return hr;
}

static HRESULT views1(HWND window)
{
    IDirectDraw *dd = NULL;
    IDirectDrawSurface *target = NULL;
    IDirectDrawPalette *palette = NULL;
    IDirectDrawClipper *clipper = NULL;
    IDirect3D *factory = NULL;
    IDirect3DDevice *device = NULL;
    IDirect3DViewport *view = NULL;
    DDSURFACEDESC desc = {.dwSize = sizeof(desc),
        .dwWidth = 32,
        .dwHeight = 32,
        .dwFlags = DDSD_WIDTH | DDSD_HEIGHT | DDSD_PIXELFORMAT | DDSD_CAPS,
        .ddsCaps = {.dwCaps = DDSCAPS_OFFSCREENPLAIN | DDSCAPS_3DDEVICE | DDSCAPS_SYSTEMMEMORY},
        .ddpfPixelFormat = {.dwSize = sizeof(DDPIXELFORMAT),
            .dwFlags = DDPF_RGB,
            .dwRGBBitCount = 32,
            .dwRBitMask = 0xff0000,
            .dwGBitMask = 0xff00,
            .dwBBitMask = 0xff}};
    PALETTEENTRY colors[256] = {0};
    DDBLTFX fill = {.dwSize = sizeof(fill), .dwFillColor = 0};
    D3DVIEWPORT vp = {.dwSize = sizeof(vp),
        .dwWidth = 32,
        .dwHeight = 32,
        .dvScaleX = 16,
        .dvScaleY = 16,
        .dvMaxX = 1,
        .dvMaxY = 1,
        .dvMaxZ = 1};
    unsigned calls = 0;
    HRESULT hr;
    REQUIRE(DirectDrawCreate(NULL, &dd, NULL));
    REQUIRE(IDirectDraw_SetCooperativeLevel(dd, window, DDSCL_NORMAL));
    REQUIRE(IDirectDraw_CreateSurface(dd, &desc, &target, NULL));
    REQUIRE(IDirectDraw_CreatePalette(dd, DDPCAPS_8BIT, colors, &palette, NULL));
    REQUIRE(IDirectDraw_CreateClipper(dd, 0, &clipper, NULL));
    base_identity((IUnknown *)dd, "dd");
    base_identity((IUnknown *)target, "target");
    base_identity((IUnknown *)palette, "palette");
    base_identity((IUnknown *)clipper, "clipper");
    QI(dd, IDirectDraw2);
    QI(dd, IDirectDraw4);
    QI(dd, IDirectDraw7);
    QI(target, IDirectDrawSurface2);
    QI(target, IDirectDrawSurface3);
    QI(target, IDirectDrawSurface4);
    QI(target, IDirectDrawSurface7);
    QI(palette, IDirectDrawPalette);
    QI(clipper, IDirectDrawClipper);
    REQUIRE(IDirectDrawSurface_Blt(target, NULL, NULL, NULL, DDBLT_COLORFILL | DDBLT_WAIT, &fill));
    REQUIRE(IDirectDraw_QueryInterface(dd, &IID_IDirect3D, (void **)&factory));
    REQUIRE(IDirectDrawSurface_QueryInterface(target, &IID_IDirect3DRGBDevice, (void **)&device));
    REQUIRE(IDirect3DDevice_EnumTextureFormats(device, first_old, &calls));
    printf("v1 format calls=%u\n", calls);
    if (calls != 1) {
        hr = E_FAIL;
        goto done;
    }
    REQUIRE(IDirect3D_CreateViewport(factory, &view, NULL));
    REQUIRE(IDirect3DDevice_AddViewport(device, view));
    REQUIRE(IDirect3DViewport_SetViewport(view, &vp));
    REQUIRE(stream(device, view));
    REQUIRE(sprite(target));
    REQUIRE(texture_load(dd, device, view));
done:
    RELEASE(view);
    RELEASE(device);
    RELEASE(factory);
    RELEASE(clipper);
    RELEASE(palette);
    RELEASE(target);
    RELEASE(dd);
    return hr;
}

int main(void)
{
    HWND window = CreateWindowW(
        L"STATIC", L"RingDX legacy trace", WS_POPUP, 0, 0, 32, 32, NULL, NULL, GetModuleHandleW(NULL), NULL);
    if (!window)
        return 1;
    printf("pointer bits=%u\n", (unsigned)(8 * sizeof(void *)));
    HRESULT v1 = views1(window);
    HRESULT v7 = views7(window);
    DestroyWindow(window);
    return FAILED(v1) || FAILED(v7);
}
