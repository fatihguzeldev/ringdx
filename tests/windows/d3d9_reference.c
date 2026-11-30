// Build in a Windows SDK command prompt: cl /nologo /O2 d3d9_reference.c d3d9.lib user32.lib
#define COBJMACROS
#include <windows.h>
#include <d3d9.h>
#include <stdio.h>
#include <string.h>

#define OK(call) do { HRESULT hr = (call); if (FAILED(hr)) { fprintf(stderr, "%s returned %08lx at line %d\n", #call, (unsigned long)hr, __LINE__); return 1; } } while (0)
#define CHECK(test) do { if (!(test)) { fprintf(stderr, "%s failed at line %d\n", #test, __LINE__); return 1; } } while (0)

struct vertex { float x, y, z; DWORD diffuse; };

static int check_pixel(IDirect3DDevice9 *device, IDirect3DSurface9 *target,
                       IDirect3DSurface9 *staging, DWORD expected_rgb, const char *label) {
    D3DLOCKED_RECT rect;
    DWORD pixel;
    OK(IDirect3DDevice9_GetRenderTargetData(device, target, staging));
    OK(IDirect3DSurface9_LockRect(staging, &rect, NULL, D3DLOCK_READONLY));
    memcpy(&pixel, (BYTE *)rect.pBits + 8 * rect.Pitch + 8 * sizeof(pixel), sizeof(pixel));
    OK(IDirect3DSurface9_UnlockRect(staging));
    printf("%s RGB %06lx\n", label, (unsigned long)(pixel & 0xffffff));
    CHECK((pixel & 0xffffff) == expected_rgb);
    return 0;
}

#include "d3d9_shader_reference.h"

static int check_alpha(IDirect3DDevice9 *device) {
    struct vertex vertices[] = {
        {-.8f, .8f,.25f,0x7f00ff00}, {-.8f,-.8f,.25f,0x7f00ff00}, {.8f,.8f,.25f,0x7f00ff00}
    };
    IDirect3DSurface9 *target, *staging;
    OK(IDirect3DDevice9_CreateRenderTarget(device,32,32,D3DFMT_A8R8G8B8,D3DMULTISAMPLE_NONE,0,FALSE,&target,NULL));
    OK(IDirect3DDevice9_CreateOffscreenPlainSurface(device,32,32,D3DFMT_A8R8G8B8,D3DPOOL_SYSTEMMEM,&staging,NULL));
    OK(IDirect3DDevice9_SetRenderTarget(device,0,target));
    OK(IDirect3DDevice9_SetFVF(device,D3DFVF_XYZ|D3DFVF_DIFFUSE));
    OK(IDirect3DDevice9_SetRenderState(device,D3DRS_LIGHTING,FALSE));
    OK(IDirect3DDevice9_SetRenderState(device,D3DRS_CULLMODE,D3DCULL_NONE));
    OK(IDirect3DDevice9_SetRenderState(device,D3DRS_ALPHATESTENABLE,TRUE));
    OK(IDirect3DDevice9_SetRenderState(device,D3DRS_ALPHAFUNC,D3DCMP_GREATEREQUAL));
    for (unsigned ref = 128; ref >= 127; --ref) {
        OK(IDirect3DDevice9_SetRenderState(device,D3DRS_ALPHAREF,ref));
        OK(IDirect3DDevice9_Clear(device,0,NULL,D3DCLEAR_TARGET,0xff0000ff,1,0));
        OK(IDirect3DDevice9_BeginScene(device));
        OK(IDirect3DDevice9_DrawPrimitiveUP(device,D3DPT_TRIANGLELIST,1,vertices,sizeof(vertices[0])));
        OK(IDirect3DDevice9_EndScene(device));
        if (check_pixel(device,target,staging,ref==128?0xff:0xff00,ref==128?"alpha rejected":"alpha accepted")) return 1;
    }
    IDirect3DSurface9_Release(staging);
    IDirect3DSurface9_Release(target);
    return 0;
}

static int check_resource_and_query(IDirect3DDevice9 *device) {
    IDirect3DTexture9 *texture;
    IDirect3DSurface9 *level, *same;
    OK(IDirect3DDevice9_CreateTexture(device, 4, 4, 1, 0, D3DFMT_A8R8G8B8, D3DPOOL_MANAGED, &texture, NULL));
    OK(IDirect3DTexture9_GetSurfaceLevel(texture, 0, &level));
    OK(IDirect3DTexture9_GetSurfaceLevel(texture, 0, &same));
    CHECK(same == level);
    IDirect3DSurface9_Release(same);
    const RECT sub = {1, 1, 3, 2};
    D3DLOCKED_RECT lock;
    OK(IDirect3DTexture9_LockRect(texture, 0, &lock, &sub, 0));
    DWORD words[] = {0x10203040, 0xfedcba98};
    memcpy(lock.pBits, words, sizeof(words));
    OK(IDirect3DTexture9_UnlockRect(texture, 0));
    IDirect3DTexture9_Release(texture);
    OK(IDirect3DSurface9_LockRect(level, &lock, NULL, D3DLOCK_READONLY));
    CHECK(!memcmp((BYTE *)lock.pBits + lock.Pitch + 4, words, sizeof(words)));
    OK(IDirect3DSurface9_UnlockRect(level));
    IDirect3DSurface9_Release(level);

    const float floats[] = {1, -2, .25f, 0};
    const int integers[] = {-3, 2, 1, 7};
    const BOOL boolean = TRUE;
    OK(IDirect3DDevice9_SetVertexShaderConstantF(device, 4, floats, 1));
    OK(IDirect3DDevice9_SetVertexShaderConstantI(device, 3, integers, 1));
    OK(IDirect3DDevice9_SetVertexShaderConstantB(device, 2, &boolean, 1));
    float fout[4]; int iout[4]; BOOL bout;
    OK(IDirect3DDevice9_GetVertexShaderConstantF(device, 4, fout, 1));
    OK(IDirect3DDevice9_GetVertexShaderConstantI(device, 3, iout, 1));
    OK(IDirect3DDevice9_GetVertexShaderConstantB(device, 2, &bout, 1));
    CHECK(!memcmp(fout, floats, sizeof(fout)) && !memcmp(iout, integers, sizeof(iout)) && bout);

    IDirect3DStateBlock9 *block;
    DWORD cull;
    OK(IDirect3DDevice9_SetRenderState(device, D3DRS_CULLMODE, D3DCULL_NONE));
    OK(IDirect3DDevice9_BeginStateBlock(device));
    OK(IDirect3DDevice9_SetRenderState(device, D3DRS_CULLMODE, D3DCULL_CW));
    OK(IDirect3DDevice9_EndStateBlock(device, &block));
    OK(IDirect3DDevice9_GetRenderState(device, D3DRS_CULLMODE, &cull));
    CHECK(cull == D3DCULL_NONE);
    OK(IDirect3DStateBlock9_Apply(block));
    OK(IDirect3DDevice9_GetRenderState(device, D3DRS_CULLMODE, &cull));
    CHECK(cull == D3DCULL_CW);
    IDirect3DStateBlock9_Release(block);

    IDirect3DQuery9 *event;
    OK(IDirect3DDevice9_CreateQuery(device, D3DQUERYTYPE_EVENT, &event));
    CHECK(IDirect3DQuery9_GetDataSize(event) == sizeof(BOOL));
    OK(IDirect3DQuery9_Issue(event, D3DISSUE_END));
    struct { DWORD before; BOOL completed; DWORD after; } guarded = {0x12345678, 0x77777777, 0xabcdef01};
    DWORD start = GetTickCount();
    HRESULT result;
    while ((result = IDirect3DQuery9_GetData(event, &guarded.completed, sizeof(BOOL), D3DGETDATA_FLUSH)) == S_FALSE) {
        CHECK(guarded.completed == 0x77777777 && GetTickCount() - start < 10000);
        Sleep(1);
    }
    CHECK(result == D3D_OK && guarded.completed && guarded.before == 0x12345678 && guarded.after == 0xabcdef01);
    IDirect3DQuery9_Release(event);
    puts("D3D9 managed level identity, lock subrectangle, constants, scoped state and guarded query passed");
    return 0;
}

static int check_reset(IDirect3DDevice9 *device, D3DPRESENT_PARAMETERS present) {
    IDirect3DSurface9 *back, *held;
    OK(IDirect3DDevice9_GetBackBuffer(device, 0, 0, D3DBACKBUFFER_TYPE_MONO, &back));
    OK(IDirect3DDevice9_SetRenderTarget(device, 0, back));
    IDirect3DSurface9_Release(back);
    OK(IDirect3DDevice9_CreateRenderTarget(device, 4, 4, D3DFMT_A8R8G8B8, D3DMULTISAMPLE_NONE, 0, FALSE, &held, NULL));
    HRESULT blocked = IDirect3DDevice9_Reset(device, &present);
    CHECK(blocked == D3DERR_INVALIDCALL);
    HRESULT status = IDirect3DDevice9_TestCooperativeLevel(device);
    IDirect3DSurface9_Release(held);
    OK(IDirect3DDevice9_Reset(device, &present));
    OK(IDirect3DDevice9_TestCooperativeLevel(device));
    printf("D3D9 Reset with explicit target %08lx, cooperative status %08lx, reset after release OK\n", (unsigned long)blocked, (unsigned long)status);
    return 0;
}

int main(void) {
    IDirect3D9 *factory = Direct3DCreate9(D3D_SDK_VERSION);
    CHECK(factory);
    HWND window = CreateWindowW(L"STATIC",L"RingDX D3D9 reference",WS_OVERLAPPEDWINDOW,0,0,32,32,NULL,NULL,GetModuleHandleW(NULL),NULL);
    CHECK(window);
    D3DPRESENT_PARAMETERS present = {0};
    present.Windowed = TRUE;
    present.SwapEffect = D3DSWAPEFFECT_DISCARD;
    present.hDeviceWindow = window;
    present.BackBufferWidth = present.BackBufferHeight = 32;
    IDirect3DDevice9 *device;
    OK(IDirect3D9_CreateDevice(factory,D3DADAPTER_DEFAULT,D3DDEVTYPE_HAL,window,D3DCREATE_SOFTWARE_VERTEXPROCESSING,&present,&device));
    int failed = check_modern_shaders(device) || check_alpha(device) ||
                 check_resource_and_query(device) || check_reset(device, present);
    IDirect3DDevice9_Release(device);
    IDirect3D9_Release(factory);
    DestroyWindow(window);
    return failed;
}
