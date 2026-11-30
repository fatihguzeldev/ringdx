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
    int failed=check_alpha(device);
    IDirect3DDevice9_Release(device);
    IDirect3D9_Release(factory);
    DestroyWindow(window);
    return failed;
}
