// Runs inside d3d9_reference.c using its native device, HRESULT and pixel checks.
static int check_modern_shaders(IDirect3DDevice9 *device) {
    const DWORD vs2[] = {
        0xfffe0200,0x0200001f,0x80000000,0x900f0000,0x0200001f,0x8000000a,0x900f0001,
        0x02000001,0xc00f0000,0x90e40000,0x02000001,0xd00f0000,0x90e40001,0xffff
    };
    const DWORD ps2[] = {
        0xffff0200,0x0200001f,0x80000000,0x900f0000,
        0x05000051,0xa00f0000,0x3f000000,0x3f000000,0x3f000000,0x3f800000,
        0x03000005,0x800f0000,0x90e40000,0xa0e40000,
        0x02000001,0x800f0800,0x80e40000,0xffff
    };
    const DWORD vs3[] = {
        0xfffe0300,0x0200001f,0x80000000,0x900f0000,0x0200001f,0x8000000a,0x900f0001,
        0x0200001f,0x80000000,0xe00f0000,0x0200001f,0x8000000a,0xe00f0001,
        0x05000030,0xf00f0000,1,1,1,0,0x02000001,0xe00f0000,0x90e40000,
        0x0200001b,0xf0e40800,0xf0e40000,0x04000001,0xe00f2000,0xf0000800,0x90e42000,0xf0000800,29,0xffff
    };
    const DWORD ps3[] = {
        0xffff0300,0x0200001f,0x8000000a,0x900f0000,0x0200002f,0xe0010800,1,
        0x02000001,0x800f0000,0x90e40000,0x01000028,0xe0e40800,0x0200005b,0x800f0001,0x90e40000,
        0x03000002,0x800f0000,0x80e40000,0x80e40001,43,0x02000001,0x800f0802,0x80e40000,0xffff
    };
    const DWORD depth_only[] = {0xffff0300,0x02000001,0x90010800,0xa0000000,0xffff};
    const struct vertex vertices[] = {
        {-.8f,.8f,.25f,0xff00ff00},{-.8f,-.8f,.25f,0xff00ff00},{.8f,.8f,.25f,0xff00ff00}
    };
    D3DCAPS9 caps;
    OK(IDirect3DDevice9_GetDeviceCaps(device,&caps));
    printf("D3D9 shader caps %08lx/%08lx, MRT %lu\n",(unsigned long)caps.VertexShaderVersion,
           (unsigned long)caps.PixelShaderVersion,(unsigned long)caps.NumSimultaneousRTs);
    if (caps.VertexShaderVersion < D3DVS_VERSION(2,0) || caps.PixelShaderVersion < D3DPS_VERSION(2,0)) return 0;
    IDirect3DSurface9 *target, *staging, *back;
    OK(IDirect3DDevice9_GetRenderTarget(device,0,&back));
    OK(IDirect3DDevice9_CreateRenderTarget(device,32,32,D3DFMT_A8R8G8B8,D3DMULTISAMPLE_NONE,0,FALSE,&target,NULL));
    OK(IDirect3DDevice9_CreateOffscreenPlainSurface(device,32,32,D3DFMT_A8R8G8B8,D3DPOOL_SYSTEMMEM,&staging,NULL));
    OK(IDirect3DDevice9_SetRenderTarget(device,0,target));
    OK(IDirect3DDevice9_SetFVF(device,D3DFVF_XYZ|D3DFVF_DIFFUSE));
    OK(IDirect3DDevice9_SetRenderState(device,D3DRS_CULLMODE,D3DCULL_NONE));
    const BOOL sm3 = caps.VertexShaderVersion >= D3DVS_VERSION(3,0) &&
                     caps.PixelShaderVersion >= D3DPS_VERSION(3,0) && caps.NumSimultaneousRTs >= 3;
    IDirect3DSurface9 *third = NULL;
    for (unsigned i = 0; i < (sm3 ? 3u : 1u); ++i) {
        IDirect3DVertexShader9 *vertex;
        IDirect3DPixelShader9 *pixel;
        OK(IDirect3DDevice9_CreateVertexShader(device,i == 0 ? vs2 : vs3,&vertex));
        OK(IDirect3DDevice9_CreatePixelShader(device,i == 0 ? ps2 : i == 1 ? ps3 : depth_only,&pixel));
        OK(IDirect3DDevice9_SetVertexShader(device,vertex));
        OK(IDirect3DDevice9_SetPixelShader(device,pixel));
        if (i == 1) {
            OK(IDirect3DDevice9_CreateRenderTarget(device,32,32,D3DFMT_A8R8G8B8,D3DMULTISAMPLE_NONE,0,FALSE,&third,NULL));
            OK(IDirect3DDevice9_SetRenderTarget(device,2,third));
        }
        OK(IDirect3DDevice9_Clear(device,0,NULL,D3DCLEAR_TARGET,0xffaa0033,1,0));
        OK(IDirect3DDevice9_BeginScene(device));
        OK(IDirect3DDevice9_DrawPrimitiveUP(device,D3DPT_TRIANGLELIST,1,vertices,sizeof(vertices[0])));
        OK(IDirect3DDevice9_EndScene(device));
        if (check_pixel(device,target,staging,i == 0 ? 0x008000 : 0xaa0033,
                        i == 0 ? "SM2 half-intensity color" : i == 1 ? "SM3 unmodified RT0" : "SM3 depth without attachment")) return 1;
        if (i == 1 && check_pixel(device,third,staging,0x00ff00,"SM3 indexed vertex, uniform derivative and RT2")) return 1;
        IDirect3DPixelShader9_Release(pixel);
        IDirect3DVertexShader9_Release(vertex);
    }
    OK(IDirect3DDevice9_SetVertexShader(device,NULL));
    OK(IDirect3DDevice9_SetPixelShader(device,NULL));
    if (third) {
        OK(IDirect3DDevice9_SetRenderTarget(device,2,NULL));
        IDirect3DSurface9_Release(third);
    }
    OK(IDirect3DDevice9_SetRenderTarget(device,0,back));
    IDirect3DSurface9_Release(back);
    IDirect3DSurface9_Release(staging);
    IDirect3DSurface9_Release(target);
    return 0;
}
