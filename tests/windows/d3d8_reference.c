// Build with the DirectX 8.1 SDK or MinGW headers and link user32.
// Resolve the installed d3d8.dll at runtime to measure the host implementation.
#define COBJMACROS
#include <windows.h>
#include <d3d8.h>
#include <math.h>
#include <stdio.h>
#include <string.h>

#define CHECK(expr) do { if (!(expr)) { fprintf(stderr, "line %d: %s\n", __LINE__, #expr); return 1; } } while (0)
#define OK(expr) do { HRESULT hr_ = (expr); if (hr_ != D3D_OK) { fprintf(stderr, "line %d: %s returned %08lx\n", __LINE__, #expr, (unsigned long)hr_); return 1; } } while (0)

static int check_shaders(IDirect3DDevice8 *device) {
    const DWORD declaration[] = {D3DVSD_STREAM(0), D3DVSD_REG(0, D3DVSDT_FLOAT3), D3DVSD_END()};
    const DWORD vertex[] = {0xfffe0101, 1, 0xc00f0000, 0x90e40000, 0xffff}; // mov oPos, v0
    const DWORD missing_input[] = {0xfffe0101, 1, 0xc00f0000, 0x90e40001, 0xffff};
    const DWORD pixel[] = {0xffff0101, 1, 0x800f0000, 0xa0e40000, 0xffff}; // mov r0, c0
    DWORD vs = 0, ps = 0, value = ~0u;
    OK(IDirect3DDevice8_SetVertexShader(device, D3DFVF_XYZ));
    OK(IDirect3DDevice8_SetVertexShader(device, 0));
    OK(IDirect3DDevice8_GetVertexShader(device, &value));
    CHECK(value == 0);
    CHECK(IDirect3DDevice8_CreateVertexShader(device, declaration, missing_input, &vs, 0) == D3DERR_INVALIDCALL);
    OK(IDirect3DDevice8_CreateVertexShader(device, declaration, vertex, &vs, 0));
    OK(IDirect3DDevice8_SetVertexShader(device, vs));
    OK(IDirect3DDevice8_DeleteVertexShader(device, vs));
    OK(IDirect3DDevice8_GetVertexShader(device, &value));
    CHECK(value == 0);

    OK(IDirect3DDevice8_CreatePixelShader(device, pixel, &ps));
    OK(IDirect3DDevice8_SetPixelShader(device, ps));
    const float red[4] = {1.0f, 0.0f, 0.0f, 1.0f};
    OK(IDirect3DDevice8_SetPixelShaderConstant(device, 0, red, 1));
    IDirect3DSurface8 *target;
    OK(IDirect3DDevice8_CreateRenderTarget(device, 32, 32, D3DFMT_A8R8G8B8, D3DMULTISAMPLE_NONE, TRUE, &target));
    OK(IDirect3DDevice8_SetRenderTarget(device, target, NULL));
    OK(IDirect3DDevice8_SetRenderState(device, D3DRS_CULLMODE, D3DCULL_NONE));
    OK(IDirect3DDevice8_SetRenderState(device, D3DRS_LIGHTING, FALSE));
    OK(IDirect3DDevice8_SetVertexShader(device, D3DFVF_XYZRHW));
    const float triangle[3][4] = {{0,0,0.5f,1},{0,31,0.5f,1},{31,0,0.5f,1}};
    OK(IDirect3DDevice8_Clear(device, 0, NULL, D3DCLEAR_TARGET, 0, 1, 0));
    OK(IDirect3DDevice8_BeginScene(device));
    OK(IDirect3DDevice8_DrawPrimitiveUP(device, D3DPT_TRIANGLELIST, 1, triangle, sizeof(triangle[0])));
    OK(IDirect3DDevice8_EndScene(device));
    D3DLOCKED_RECT lock;
    OK(IDirect3DSurface8_LockRect(target, &lock, NULL, D3DLOCK_READONLY));
    DWORD argb;
    memcpy(&argb, (const BYTE *)lock.pBits + 8 * lock.Pitch + 8 * 4, sizeof(argb));
    OK(IDirect3DSurface8_UnlockRect(target));
    CHECK(argb == 0xffff0000);
    D3DCAPS8 caps;
    OK(IDirect3DDevice8_GetDeviceCaps(device,&caps));
    if (caps.PixelShaderVersion >= D3DPS_VERSION(1,4)) {
        const DWORD phase_shader[] = {0xffff0104, 1,0x800f0001,0xa0e40000, 0xfffd,
            1,0x80070000,0x80e40001, 1,0x80080000,0xa0ff0000, 0xffff};
        DWORD ps14;
        OK(IDirect3DDevice8_CreatePixelShader(device,phase_shader,&ps14));
        OK(IDirect3DDevice8_SetPixelShader(device,ps14));
        OK(IDirect3DDevice8_Clear(device,0,NULL,D3DCLEAR_TARGET,0,1,0));
        OK(IDirect3DDevice8_BeginScene(device));
        OK(IDirect3DDevice8_DrawPrimitiveUP(device,D3DPT_TRIANGLELIST,1,triangle,sizeof(triangle[0])));
        OK(IDirect3DDevice8_EndScene(device));
        OK(IDirect3DSurface8_LockRect(target,&lock,NULL,D3DLOCK_READONLY));
        memcpy(&argb,(const BYTE *)lock.pBits+8*lock.Pitch+8*4,sizeof(argb));
        OK(IDirect3DSurface8_UnlockRect(target));
        CHECK(argb == 0xffff0000);
        OK(IDirect3DDevice8_DeletePixelShader(device,ps14));
        printf("D3D8.1 two-phase pixel %08lx\n",(unsigned long)argb);
    } else {
        printf("D3D8.1 two-phase shader unavailable on this adapter\n");
    }
    IDirect3DSurface8_Release(target);
    OK(IDirect3DDevice8_DeletePixelShader(device, ps));
    OK(IDirect3DDevice8_GetPixelShader(device, &value));
    CHECK(value == 0);
    printf("D3D8 shader pixel %08lx; bound deletion clears vertex and pixel handles\n", (unsigned long)argb);
    return 0;
}

static int check_processed_vertex(IDirect3DDevice8 *device) {
    const float input[3] = {-0.5f, 0.5f, 0.25f};
    const D3DVIEWPORT8 viewport = {0,0,32,32,0,1};
    IDirect3DVertexBuffer8 *source, *target;
    BYTE *bytes;
    const DWORD usage = D3DUSAGE_SOFTWAREPROCESSING;
    OK(IDirect3DDevice8_CreateVertexBuffer(device, sizeof(input), usage, D3DFVF_XYZ, D3DPOOL_SYSTEMMEM, &source));
    OK(IDirect3DDevice8_CreateVertexBuffer(device, 16, usage, D3DFVF_XYZRHW, D3DPOOL_SYSTEMMEM, &target));
    OK(IDirect3DVertexBuffer8_Lock(source, 0, 0, &bytes, 0));
    memcpy(bytes, input, sizeof(input));
    OK(IDirect3DVertexBuffer8_Unlock(source));
    OK(IDirect3DDevice8_SetViewport(device, &viewport));
    OK(IDirect3DDevice8_SetVertexShader(device, D3DFVF_XYZ));
    OK(IDirect3DDevice8_SetStreamSource(device, 0, source, sizeof(input)));
    OK(IDirect3DDevice8_ProcessVertices(device, 0, 0, 1, target, 0));
    OK(IDirect3DVertexBuffer8_Lock(target, 0, 0, &bytes, D3DLOCK_READONLY));
    float xyzw[4];
    memcpy(xyzw, bytes, sizeof(xyzw));
    OK(IDirect3DVertexBuffer8_Unlock(target));
    const float expected[4] = {8,8,0.25f,1};
    for (int lane = 0; lane < 4; lane++) CHECK(fabsf(xyzw[lane] - expected[lane]) < 0.0001f);
    printf("D3D8 ProcessVertices %g %g %g %g\n", xyzw[0],xyzw[1],xyzw[2],xyzw[3]);
    IDirect3DVertexBuffer8_Release(target);
    IDirect3DVertexBuffer8_Release(source);
    return 0;
}

static int check_patch(IDirect3DDevice8 *device) {
    D3DCAPS8 caps;
    OK(IDirect3DDevice8_GetDeviceCaps(device, &caps));
    if (!(caps.DevCaps & D3DDEVCAPS_RTPATCHES)) {
        printf("D3D8 RT patches unavailable on this adapter\n");
        return 0;
    }
    const struct { float x,y,z; DWORD color; } vertices[] = {
        {-1,-1,.25f,0xff00ff00},{0,1,.25f,0xff00ff00},{1,-1,.25f,0xff00ff00}
    };
    IDirect3DVertexBuffer8 *source;
    const DWORD fvf = D3DFVF_XYZ | D3DFVF_DIFFUSE;
    OK(IDirect3DDevice8_CreateVertexBuffer(device, sizeof(vertices), D3DUSAGE_RTPATCHES, fvf, D3DPOOL_DEFAULT, &source));
    BYTE *mapped;
    OK(IDirect3DVertexBuffer8_Lock(source,0,0,&mapped,0));
    memcpy(mapped, vertices,sizeof(vertices));
    OK(IDirect3DVertexBuffer8_Unlock(source));
    OK(IDirect3DDevice8_SetVertexShader(device,fvf));
    OK(IDirect3DDevice8_SetStreamSource(device,0,source,sizeof(vertices[0])));
    const D3DTRIPATCH_INFO info = {0,3,D3DBASIS_BEZIER,D3DORDER_LINEAR};
    const float segments[] = {2,2,2};
    OK(IDirect3DDevice8_BeginScene(device));
    OK(IDirect3DDevice8_DrawTriPatch(device,7,segments,&info));
    OK(IDirect3DDevice8_SetStreamSource(device,0,NULL,0));
    OK(IDirect3DDevice8_Clear(device,0,NULL,D3DCLEAR_TARGET,0,1,0));
    OK(IDirect3DDevice8_DrawTriPatch(device,7,NULL,NULL));
    OK(IDirect3DDevice8_EndScene(device));
    OK(IDirect3DDevice8_DeletePatch(device,7));
    IDirect3DSurface8 *target;
    OK(IDirect3DDevice8_GetRenderTarget(device,&target));
    D3DLOCKED_RECT lock;
    OK(IDirect3DSurface8_LockRect(target,&lock,NULL,D3DLOCK_READONLY));
    DWORD pixel;
    memcpy(&pixel,(const BYTE *)lock.pBits + 16*lock.Pitch + 16*4,sizeof(pixel));
    OK(IDirect3DSurface8_UnlockRect(target));
    CHECK(pixel == 0xff00ff00);
    printf("D3D8 captured triangular patch pixel %08lx\n",(unsigned long)pixel);
    IDirect3DSurface8_Release(target);
    IDirect3DVertexBuffer8_Release(source);
    return 0;
}

static int check_copy_and_state(IDirect3DDevice8 *device) {
    IDirect3DSurface8 *source, *target;
    OK(IDirect3DDevice8_CreateImageSurface(device, 4, 4, D3DFMT_A8R8G8B8, &source));
    OK(IDirect3DDevice8_CreateRenderTarget(device, 8, 8, D3DFMT_A8R8G8B8, D3DMULTISAMPLE_NONE, TRUE, &target));
    OK(IDirect3DDevice8_SetRenderTarget(device, target, NULL));
    OK(IDirect3DDevice8_Clear(device, 0, NULL, D3DCLEAR_TARGET, 0xff010203, 1, 0));
    const RECT sub = {1, 1, 3, 3};
    const POINT destination = {3, 2};
    D3DLOCKED_RECT lock;
    OK(IDirect3DSurface8_LockRect(source, &lock, &sub, 0));
    for (unsigned y = 0; y < 2; ++y) {
        const DWORD row[] = {0xff000010 + 2*y, 0xff000011 + 2*y};
        memcpy((BYTE *)lock.pBits + y*lock.Pitch, row, sizeof(row));
    }
    OK(IDirect3DSurface8_UnlockRect(source));
    OK(IDirect3DDevice8_CopyRects(device, source, &sub, 1, target, &destination));
    OK(IDirect3DSurface8_LockRect(target, &lock, NULL, D3DLOCK_READONLY));
    for (unsigned y = 0; y < 8; ++y) for (unsigned x = 0; x < 8; ++x) {
        DWORD actual;
        memcpy(&actual, (BYTE *)lock.pBits + y*lock.Pitch + 4*x, sizeof(actual));
        const DWORD expected = x >= 3 && x < 5 && y >= 2 && y < 4
            ? 0xff000010 + (y-2)*2 + x-3 : 0xff010203;
        CHECK(actual == expected);
    }
    OK(IDirect3DSurface8_UnlockRect(target));
    IDirect3DSurface8_Release(source);
    IDirect3DSurface8_Release(target);

    DWORD token, cull;
    OK(IDirect3DDevice8_SetRenderState(device, D3DRS_CULLMODE, D3DCULL_NONE));
    OK(IDirect3DDevice8_BeginStateBlock(device));
    OK(IDirect3DDevice8_SetRenderState(device, D3DRS_CULLMODE, D3DCULL_CW));
    OK(IDirect3DDevice8_EndStateBlock(device, &token));
    OK(IDirect3DDevice8_GetRenderState(device, D3DRS_CULLMODE, &cull));
    CHECK(cull == D3DCULL_NONE);
    OK(IDirect3DDevice8_ApplyStateBlock(device, token));
    OK(IDirect3DDevice8_GetRenderState(device, D3DRS_CULLMODE, &cull));
    CHECK(cull == D3DCULL_CW);
    OK(IDirect3DDevice8_DeleteStateBlock(device, token));

    IDirect3DIndexBuffer8 *indices, *returned;
    OK(IDirect3DDevice8_CreateIndexBuffer(device, 6, D3DUSAGE_SOFTWAREPROCESSING, D3DFMT_INDEX16, D3DPOOL_MANAGED, &indices));
    OK(IDirect3DDevice8_SetIndices(device, indices, 3));
    UINT base = ~0u;
    OK(IDirect3DDevice8_GetIndices(device, &returned, &base));
    CHECK(returned == indices && base == 3);
    IDirect3DIndexBuffer8_Release(returned);
    OK(IDirect3DDevice8_SetIndices(device, NULL, 0));
    IDirect3DIndexBuffer8_Release(indices);
    puts("D3D8 CopyRects guarded region, partial lock pitch, recorded state and base index passed");
    return 0;
}

static int check_reset(IDirect3DDevice8 *device, D3DPRESENT_PARAMETERS params) {
    IDirect3DSurface8 *implicit, *held;
    OK(IDirect3DDevice8_GetBackBuffer(device, 0, D3DBACKBUFFER_TYPE_MONO, &implicit));
    OK(IDirect3DDevice8_SetRenderTarget(device, implicit, NULL));
    IDirect3DSurface8_Release(implicit);
    OK(IDirect3DDevice8_SetStreamSource(device, 0, NULL, 0));
    OK(IDirect3DDevice8_CreateRenderTarget(device, 8, 8, D3DFMT_A8R8G8B8, D3DMULTISAMPLE_NONE, FALSE, &held));
    HRESULT blocked = IDirect3DDevice8_Reset(device, &params);
    CHECK(blocked == D3DERR_INVALIDCALL);
    HRESULT before = IDirect3DDevice8_TestCooperativeLevel(device);
    IDirect3DSurface8_Release(held);
    OK(IDirect3DDevice8_Reset(device, &params));
    OK(IDirect3DDevice8_TestCooperativeLevel(device));
    printf("D3D8 Reset with explicit target %08lx, cooperative status %08lx, reset after release OK\n",
           (unsigned long)blocked, (unsigned long)before);
    return 0;
}

int main(void) {
    HMODULE dll = LoadLibraryW(L"d3d8.dll");
    CHECK(dll);
    IDirect3D8 *(WINAPI *create_d3d8)(UINT) = (IDirect3D8 *(WINAPI *)(UINT))GetProcAddress(dll, "Direct3DCreate8");
    CHECK(create_d3d8);
    IDirect3D8 *d3d = create_d3d8(D3D_SDK_VERSION);
    CHECK(d3d);
    HWND window = CreateWindowExW(0, L"STATIC", L"RingDX D3D8 reference", WS_POPUP | WS_VISIBLE,
                                 0,0,32,32,NULL,NULL,GetModuleHandleW(NULL),NULL);
    CHECK(window);
    D3DDISPLAYMODE mode;
    OK(IDirect3D8_GetAdapterDisplayMode(d3d, D3DADAPTER_DEFAULT, &mode));
    D3DPRESENT_PARAMETERS params = {0};
    params.Windowed = TRUE;
    params.hDeviceWindow = window;
    params.BackBufferWidth = params.BackBufferHeight = 32;
    params.BackBufferCount = 1;
    params.BackBufferFormat = mode.Format;
    params.SwapEffect = D3DSWAPEFFECT_DISCARD;
    IDirect3DDevice8 *device;
    OK(IDirect3D8_CreateDevice(d3d, D3DADAPTER_DEFAULT, D3DDEVTYPE_HAL, window,
                              D3DCREATE_SOFTWARE_VERTEXPROCESSING, &params, &device));
    int failed = check_shaders(device) || check_processed_vertex(device) || check_patch(device) ||
                 check_copy_and_state(device) || check_reset(device, params);
    IDirect3DDevice8_Release(device);
    IDirect3D8_Release(d3d);
    DestroyWindow(window);
    FreeLibrary(dll);
    return failed;
}
