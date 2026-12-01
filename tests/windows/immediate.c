#define COBJMACROS
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <ddraw.h>
#include <d3d.h>
#include <stddef.h>
#include <stdio.h>
#include <string.h>

#define TRY(call) do { hr = (call); if (FAILED(hr)) { \
    fprintf(stderr, "%s failed with %08lx\n", #call, (unsigned long)hr); goto done; } } while (0)

_Static_assert(sizeof(D3DVIEWPORT7) == 24 && sizeof(D3DMATERIAL7) == 68 && sizeof(D3DLIGHT7) == 104,
    "fixed-size inline device7 value layouts");
enum { WIDTH = 32, HEIGHT = 32, FOREGROUND = 0xff00ff, BACKGROUND = 0x0000ff };
static D3DTLVERTEX vertices[3] = {
    {.sx = 4, .sy = 4, .sz = 0.5f, .rhw = 1, .color = 0xff000000u | FOREGROUND},
    {.sx = 27, .sy = 4, .sz = 0.5f, .rhw = 1, .color = 0xff000000u | FOREGROUND},
    {.sx = 4, .sy = 27, .sz = 0.5f, .rhw = 1, .color = 0xff000000u | FOREGROUND}
};
static D3DVIEWPORT2 viewport2 = {
    .dwSize = sizeof(viewport2), .dwWidth = WIDTH, .dwHeight = HEIGHT,
    .dvClipX = -1, .dvClipY = 1, .dvClipWidth = 2, .dvClipHeight = 2, .dvMaxZ = 1
};

static HRESULT draw_v1(IDirectDraw *dd, IDirectDrawSurface *target)
{
    IDirect3D *d3d = NULL;
    IDirect3DDevice *device = NULL;
    IDirect3DViewport *view = NULL;
    IDirect3DExecuteBuffer *buffer = NULL;
    D3DVIEWPORT viewport = {.dwSize = sizeof(viewport), .dwWidth = WIDTH, .dwHeight = HEIGHT,
        .dvScaleX = WIDTH / 2, .dvScaleY = HEIGHT / 2, .dvMaxX = 1, .dvMaxY = 1, .dvMaxZ = 1};
    struct program {
        D3DTLVERTEX vertices[3];
        D3DHVERTEX homogeneous[3];
        D3DINSTRUCTION set_state;
        D3DSTATE state[2];
        D3DINSTRUCTION process;
        D3DPROCESSVERTICES copy;
        D3DINSTRUCTION draw;
        D3DTRIANGLE triangle;
        D3DINSTRUCTION exit;
    } program = {
        .set_state = {D3DOP_STATERENDER, sizeof(D3DSTATE), 2},
        .state = {{.drstRenderStateType = D3DRENDERSTATE_CULLMODE, .dwArg = {D3DCULL_NONE}},
                  {.drstRenderStateType = D3DRENDERSTATE_ZENABLE, .dwArg = {FALSE}}},
        .process = {D3DOP_PROCESSVERTICES, sizeof(D3DPROCESSVERTICES), 1},
        .copy = {.dwFlags = D3DPROCESSVERTICES_COPY, .dwCount = 3},
        .draw = {D3DOP_TRIANGLE, sizeof(D3DTRIANGLE), 1},
        .triangle = {.v1 = 0, .v2 = 1, .v3 = 2, .wFlags = D3DTRIFLAG_START},
        .exit = {D3DOP_EXIT, 0, 0}
    };
    _Static_assert(sizeof(struct program) == 3 * (sizeof(D3DTLVERTEX) + sizeof(D3DHVERTEX)) + 4 * sizeof(D3DINSTRUCTION)
        + 2 * sizeof(D3DSTATE) + sizeof(D3DPROCESSVERTICES) + sizeof(D3DTRIANGLE), "stream padding");
    D3DEXECUTEBUFFERDESC desc = {.dwSize = sizeof(desc), .dwFlags = D3DDEB_BUFSIZE | D3DDEB_CAPS,
        .dwCaps = D3DDEBCAPS_SYSTEMMEMORY, .dwBufferSize = sizeof(program)};
    D3DEXECUTEBUFFERDESC locked = {.dwSize = sizeof(locked)};
    D3DEXECUTEDATA data = {.dwSize = sizeof(data), .dwVertexCount = 3,
        .dwInstructionOffset = offsetof(struct program, set_state),
        .dwInstructionLength = sizeof(program) - offsetof(struct program, set_state)};
    HRESULT hr;
    BOOL in_scene = FALSE;
    TRY(IDirectDraw_QueryInterface(dd, &IID_IDirect3D, (void **)&d3d));
    TRY(IDirectDrawSurface_QueryInterface(target, &IID_IDirect3DRGBDevice, (void **)&device));
    TRY(IDirect3D_CreateViewport(d3d, &view, NULL));
    TRY(IDirect3DDevice_AddViewport(device, view));
    TRY(IDirect3DViewport_SetViewport(view, &viewport));
    TRY(IDirect3DDevice_CreateExecuteBuffer(device, &desc, &buffer, NULL));
    TRY(IDirect3DExecuteBuffer_Lock(buffer, &locked));
    memcpy(program.vertices, vertices, sizeof(vertices));
    memcpy(locked.lpData, &program, sizeof(program));
    TRY(IDirect3DExecuteBuffer_Unlock(buffer));
    TRY(IDirect3DExecuteBuffer_SetExecuteData(buffer, &data));
    TRY(IDirect3DDevice_BeginScene(device));
    in_scene = TRUE;
    TRY(IDirect3DDevice_Execute(device, buffer, view, D3DEXECUTE_UNCLIPPED));

    /* A second primitive crosses the left clip plane. Supply D3DHVERTEX
       alongside screen vertices exactly as a software transform producer can. */
    const float edge_xy[3][2] = {{-5, 24}, {10, 24}, {5, 30}};
    for (unsigned i = 0; i < 3; ++i) {
        program.vertices[i].sx = edge_xy[i][0];
        program.vertices[i].sy = edge_xy[i][1];
        program.homogeneous[i].dwFlags = i == 0 ? D3DCLIP_LEFT : 0;
        program.homogeneous[i].hx = edge_xy[i][0] / (WIDTH / 2.0f) - 1;
        program.homogeneous[i].hy = 1 - edge_xy[i][1] / (HEIGHT / 2.0f);
        program.homogeneous[i].hz = 0.5f;
    }
    TRY(IDirect3DExecuteBuffer_Lock(buffer, &locked));
    memcpy(locked.lpData, &program, sizeof(program));
    TRY(IDirect3DExecuteBuffer_Unlock(buffer));
    data.dwHVertexOffset = offsetof(struct program, homogeneous);
    TRY(IDirect3DExecuteBuffer_SetExecuteData(buffer, &data));
    TRY(IDirect3DDevice_Execute(device, buffer, view, D3DEXECUTE_CLIPPED));
    in_scene = FALSE;
    TRY(IDirect3DDevice_EndScene(device));
done:
    if (in_scene) IDirect3DDevice_EndScene(device);
    if (buffer) IDirect3DExecuteBuffer_Release(buffer);
    if (device) IDirect3DDevice_Release(device);
    if (view) IDirect3DViewport_Release(view);
    if (d3d) IDirect3D_Release(d3d);
    return hr;
}

static HRESULT draw_v2(IDirectDraw *dd, IDirectDrawSurface *target)
{
    IDirect3D2 *d3d = NULL;
    IDirect3DDevice2 *device = NULL;
    IDirect3DViewport2 *view = NULL;
    IDirect3D2 *projected_factory = NULL;
    D3DVIEWPORT legacy = {.dwSize = sizeof(legacy)};
    HRESULT hr;
    BOOL in_scene = FALSE, in_primitive = FALSE;
    TRY(IDirectDraw_QueryInterface(dd, &IID_IDirect3D2, (void **)&d3d));
    TRY(IDirect3D2_CreateDevice(d3d, &IID_IDirect3DRGBDevice, target, &device));
    TRY(IDirect3D2_CreateViewport(d3d, &view, NULL));
    TRY(IDirect3DDevice2_AddViewport(device, view));
    TRY(IDirect3DViewport2_SetViewport2(view, &viewport2));
    TRY(IDirect3DViewport2_GetViewport(view, &legacy));
    if (legacy.dwWidth != WIDTH || legacy.dwHeight != HEIGHT ||
        legacy.dvScaleX != WIDTH / 2 || legacy.dvScaleY != HEIGHT / 2 ||
        legacy.dvMaxX != 1 || legacy.dvMaxY != 1 || legacy.dvMinZ != 0 || legacy.dvMaxZ != 1) {
        fprintf(stderr, "GetViewport returned unexpected scale, maximum or depth range\n");
        hr = E_FAIL;
        goto done;
    }
    TRY(IDirect3DDevice2_GetDirect3D(device, &projected_factory));
    if (projected_factory != d3d) {
        fprintf(stderr, "GetDirect3D returned a different v2 factory\n");
        hr = E_FAIL;
        goto done;
    }
    TRY(IDirect3DDevice2_SetCurrentViewport(device, view));
    TRY(IDirect3DDevice2_SetRenderState(device, D3DRENDERSTATE_CULLMODE, D3DCULL_NONE));
    TRY(IDirect3DDevice2_SetRenderState(device, D3DRENDERSTATE_ZENABLE, FALSE));
    TRY(IDirect3DDevice2_BeginScene(device));
    in_scene = TRUE;
    TRY(IDirect3DDevice2_Begin(device, D3DPT_TRIANGLELIST, D3DVT_TLVERTEX, 0));
    in_primitive = TRUE;
    for (size_t i = 0; i < 3; i++)
        TRY(IDirect3DDevice2_Vertex(device, &vertices[i]));
    in_primitive = FALSE;
    TRY(IDirect3DDevice2_End(device, 0));
    in_scene = FALSE;
    TRY(IDirect3DDevice2_EndScene(device));
done:
    if (in_primitive) IDirect3DDevice2_End(device, 0);
    if (in_scene) IDirect3DDevice2_EndScene(device);
    if (device) IDirect3DDevice2_Release(device);
    if (view) IDirect3DViewport2_Release(view);
    if (projected_factory) IDirect3D2_Release(projected_factory);
    if (d3d) IDirect3D2_Release(d3d);
    return hr;
}

static HRESULT draw_v3(IDirectDraw *dd, IDirectDrawSurface *target)
{
    IDirect3D3 *d3d = NULL;
    IDirectDrawSurface4 *surface4 = NULL;
    IDirect3DDevice3 *device = NULL;
    IDirect3DViewport3 *view = NULL;
    IDirect3DVertexBuffer *vb = NULL;
    D3DVERTEXBUFFERDESC desc = {.dwSize = sizeof(desc), .dwCaps = D3DVBCAPS_SYSTEMMEMORY,
        .dwFVF = D3DFVF_TLVERTEX, .dwNumVertices = 3};
    void *data;
    HRESULT hr;
    BOOL in_scene = FALSE;
    TRY(IDirectDraw_QueryInterface(dd, &IID_IDirect3D3, (void **)&d3d));
    TRY(IDirectDrawSurface_QueryInterface(target, &IID_IDirectDrawSurface4, (void **)&surface4));
    TRY(IDirect3D3_CreateDevice(d3d, &IID_IDirect3DRGBDevice, surface4, &device, NULL));
    TRY(IDirect3D3_CreateViewport(d3d, &view, NULL));
    TRY(IDirect3DDevice3_AddViewport(device, view));
    TRY(IDirect3DViewport3_SetViewport2(view, &viewport2));
    TRY(IDirect3DDevice3_SetCurrentViewport(device, view));
    TRY(IDirect3DDevice3_SetRenderState(device, D3DRENDERSTATE_CULLMODE, D3DCULL_NONE));
    TRY(IDirect3DDevice3_SetRenderState(device, D3DRENDERSTATE_ZENABLE, FALSE));
    TRY(IDirect3D3_CreateVertexBuffer(d3d, &desc, &vb, 0, NULL));
    TRY(IDirect3DVertexBuffer_Lock(vb, DDLOCK_WAIT | DDLOCK_WRITEONLY, &data, NULL));
    memcpy(data, vertices, sizeof(vertices));
    TRY(IDirect3DVertexBuffer_Unlock(vb));
    TRY(IDirect3DDevice3_BeginScene(device));
    in_scene = TRUE;
    TRY(IDirect3DDevice3_DrawPrimitiveVB(device, D3DPT_TRIANGLELIST, vb, 0, 3, 0));
    in_scene = FALSE;
    TRY(IDirect3DDevice3_EndScene(device));
done:
    if (in_scene) IDirect3DDevice3_EndScene(device);
    if (vb) IDirect3DVertexBuffer_Release(vb);
    if (device) IDirect3DDevice3_Release(device);
    if (view) IDirect3DViewport3_Release(view);
    if (surface4) IDirectDrawSurface4_Release(surface4);
    if (d3d) IDirect3D3_Release(d3d);
    return hr;
}

static HRESULT check_version(unsigned version, HWND window)
{
    IDirectDraw *dd = NULL;
    IDirectDrawSurface *target = NULL;
    DDSURFACEDESC desc = {.dwSize = sizeof(desc), .dwWidth = WIDTH, .dwHeight = HEIGHT,
        .dwFlags = DDSD_WIDTH | DDSD_HEIGHT | DDSD_PIXELFORMAT | DDSD_CAPS,
        .ddsCaps = {.dwCaps = DDSCAPS_OFFSCREENPLAIN | DDSCAPS_3DDEVICE | DDSCAPS_SYSTEMMEMORY},
        .ddpfPixelFormat = {.dwSize = sizeof(DDPIXELFORMAT), .dwFlags = DDPF_RGB,
            .dwRGBBitCount = 32, .dwRBitMask = 0xff0000, .dwGBitMask = 0xff00, .dwBBitMask = 0xff}};
    DDSURFACEDESC locked = {.dwSize = sizeof(locked)};
    DDBLTFX fill = {.dwSize = sizeof(fill), .dwFillColor = BACKGROUND};
    HRESULT hr;
    DWORD inside, outside, clipped_edge;
    TRY(DirectDrawCreate(NULL, &dd, NULL));
    TRY(IDirectDraw_SetCooperativeLevel(dd, window, DDSCL_NORMAL));
    TRY(IDirectDraw_CreateSurface(dd, &desc, &target, NULL));
    TRY(IDirectDrawSurface_Blt(target, NULL, NULL, NULL, DDBLT_COLORFILL | DDBLT_WAIT, &fill));
    if (version == 1) TRY(draw_v1(dd, target));
    else if (version == 2) TRY(draw_v2(dd, target));
    else TRY(draw_v3(dd, target));
    TRY(IDirectDrawSurface_Lock(target, NULL, &locked, DDLOCK_WAIT | DDLOCK_READONLY, NULL));
    const BYTE *base = locked.lpSurface;
    memcpy(&inside, base + 8 * locked.lPitch + 8 * 4, sizeof(inside));
    memcpy(&outside, base + 27 * locked.lPitch + 27 * 4, sizeof(outside));
    memcpy(&clipped_edge, base + 25 * locked.lPitch + 1 * 4, sizeof(clipped_edge));
    TRY(IDirectDrawSurface_Unlock(target, locked.lpSurface));
    inside &= 0xffffff; outside &= 0xffffff;
    printf("d3d%u inside=%06lx outside=%06lx\n", version, inside, outside);
    if (inside != FOREGROUND || outside != BACKGROUND) hr = E_FAIL;
    if (version == 1) {
        clipped_edge &= 0xffffff;
        printf("d3d1 clipped_edge=%06lx\n", clipped_edge);
        if (clipped_edge != FOREGROUND) hr = E_FAIL;
    }
done:
    if (target) IDirectDrawSurface_Release(target);
    if (dd) IDirectDraw_Release(dd);
    return hr;
}

int main(void)
{
    HWND window = CreateWindowW(L"STATIC", L"RingDX immediate triangle", WS_POPUP,
                                0, 0, WIDTH, HEIGHT, NULL, NULL, GetModuleHandleW(NULL), NULL);
    if (!window) return 1;
    int status = 0;
    for (unsigned version = 1; version <= 3; version++)
        if (FAILED(check_version(version, window))) status = 1;
    DestroyWindow(window);
    return status;
}
