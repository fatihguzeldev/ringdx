static int dependent_sample8(DEVICE *device, IDirect3DSurface8 *target, IDirect3DSurface8 *original) {
    // tex t0; texreg2ar t1,t0; mov r0,t1. AR=(.75,.25) selects the upper-right texel.
    static const DWORD code[] = {0xffff0101, 66, 0xb00f0000, 69,         0xb00f0001,
                                 0xb0e40000, 1,  0x800f0000, 0xb0e40001, 0xffff};
    static const struct {
        float x, y, z, w, u, v;
    } tri[] = {{1, 1, .5f, 1, .5f, .5f}, {7, 1, .5f, 1, .5f, .5f}, {1, 7, .5f, 1, .5f, .5f}};
    static const DWORD table[] = {0xff112233, 0xff43b76d, 0xffabcdef, 0xffcabbad};
    IDirect3DTexture8 *textures[2] = {NULL, NULL};
    DWORD shader = 0;
    CHECK(SUCCEEDED(IDirect3DDevice8_CreatePixelShader(device, code, &shader)));
    for (unsigned i = 0; i < 2; ++i) {
        unsigned n = i + 1;
        CHECK(SUCCEEDED(IDirect3DDevice8_CreateTexture(device, n, n, 1, 0, D3DFMT_A8R8G8B8, D3DPOOL_MANAGED,
                                                       &textures[i])));
        D3DLOCKED_RECT lock;
        CHECK(SUCCEEDED(IDirect3DTexture8_LockRect(textures[i], 0, &lock, NULL, 0)));
        if (!i) {
            DWORD ar = 0xbf400000;
            memcpy(lock.pBits, &ar, sizeof(ar));
        } else
            for (unsigned row = 0; row < n; ++row)
                memcpy((BYTE *)lock.pBits + row * lock.Pitch, table + row * n, n * sizeof(DWORD));
        CHECK(SUCCEEDED(IDirect3DTexture8_UnlockRect(textures[i], 0)));
        CHECK(SUCCEEDED(IDirect3DDevice8_SetTexture(device, i, (IDirect3DBaseTexture8 *)textures[i])));
        CHECK(SUCCEEDED(IDirect3DDevice8_SetTextureStageState(device, i, D3DTSS_MINFILTER, D3DTEXF_POINT)));
        CHECK(SUCCEEDED(IDirect3DDevice8_SetTextureStageState(device, i, D3DTSS_MAGFILTER, D3DTEXF_POINT)));
    }
    CHECK(SUCCEEDED(IDirect3DDevice8_SetRenderTarget(device, target, NULL)));
    CHECK(SUCCEEDED(IDirect3DDevice8_SetVertexShader(device, D3DFVF_XYZRHW | D3DFVF_TEX1)));
    CHECK(SUCCEEDED(IDirect3DDevice8_SetPixelShader(device, shader)));
    CHECK(SUCCEEDED(IDirect3DDevice8_BeginScene(device)));
    CHECK(SUCCEEDED(IDirect3DDevice8_DrawPrimitiveUP(device, D3DPT_TRIANGLELIST, 1, tri, sizeof(tri[0]))));
    CHECK(SUCCEEDED(IDirect3DDevice8_EndScene(device)));
    CHECK(SUCCEEDED(IDirect3DDevice8_SetRenderTarget(device, original, NULL)));
    D3DLOCKED_RECT result;
    CHECK(SUCCEEDED(IDirect3DSurface8_LockRect(target, &result, NULL, D3DLOCK_READONLY)));
    DWORD pixel;
    memcpy(&pixel, (BYTE *)result.pBits + 2 * result.Pitch + 2 * sizeof(DWORD), sizeof(pixel));
    CHECK(SUCCEEDED(IDirect3DSurface8_UnlockRect(target)));
    printf("ps_1_1 texreg2ar pixel = %08lx\n", (unsigned long)pixel);
    CHECK(pixel == table[1]);
    CHECK(SUCCEEDED(IDirect3DDevice8_SetPixelShader(device, 0)));
    CHECK(SUCCEEDED(IDirect3DDevice8_DeletePixelShader(device, shader)));
    for (unsigned i = 0; i < 2; ++i) {
        CHECK(SUCCEEDED(IDirect3DDevice8_SetTexture(device, i, NULL)));
        IDirect3DTexture8_Release(textures[i]);
    }
    return 0;
}

static int patch_and_profile8(DEVICE *device, D3DCAPS8 caps) {
    static const DWORD ps14[] = {0xffff0104, 1, 0x800f0000, 0x90e40000, 0xffff};
    DWORD pixel = 0;
    HRESULT hr = IDirect3DDevice8_CreatePixelShader(device, ps14, &pixel);
    trace_hr("CreatePixelShader(ps_1_4)", hr);
    if (caps.PixelShaderVersion >= D3DPS_VERSION(1, 4))
        CHECK(SUCCEEDED(hr));
    if (SUCCEEDED(hr))
        CHECK(SUCCEEDED(IDirect3DDevice8_DeletePixelShader(device, pixel)));
    printf("D3D8 caps ps=%08lx RTPATCHES=%u\n", (unsigned long)caps.PixelShaderVersion,
           !!(caps.DevCaps & D3DDEVCAPS_RTPATCHES));
    if (!(caps.DevCaps & D3DDEVCAPS_RTPATCHES))
        return 0;
    static const DWORD decl[] = {D3DVSD_STREAM(0), D3DVSD_REG(D3DVSDE_POSITION, D3DVSDT_FLOAT3),
                                 D3DVSD_END()};
    DWORD layout = 0;
    IDirect3DVertexBuffer8 *vb = NULL;
    CHECK(SUCCEEDED(IDirect3DDevice8_CreateVertexShader(device, decl, NULL, &layout, D3DUSAGE_SOFTWAREPROCESSING)));
    CHECK(SUCCEEDED(IDirect3DDevice8_CreateVertexBuffer(device, 16 * 3 * sizeof(float), D3DUSAGE_RTPATCHES, 0,
                                                        D3DPOOL_DEFAULT, &vb)));
    BYTE *dst = NULL;
    CHECK(SUCCEEDED(IDirect3DVertexBuffer8_Lock(vb, 0, 0, &dst, 0)));
    for (unsigned j = 0; j < 4; ++j)
        for (unsigned i = 0; i < 4; ++i) {
            float point[3] = {-.75f + i * .5f, -.75f + j * .5f, .5f};
            memcpy(dst + (j * 4 + i) * sizeof(point), point, sizeof(point));
        }
    CHECK(SUCCEEDED(IDirect3DVertexBuffer8_Unlock(vb)));
    CHECK(SUCCEEDED(IDirect3DDevice8_SetVertexShader(device, layout)));
    CHECK(SUCCEEDED(IDirect3DDevice8_SetStreamSource(device, 0, vb, 3 * sizeof(float))));
    D3DRECTPATCH_INFO info = {0, 0, 4, 4, 4, D3DBASIS_BEZIER, D3DORDER_CUBIC};
    const float segments[4] = {2, 2, 2, 2};
    CHECK(SUCCEEDED(IDirect3DDevice8_BeginScene(device)));
    hr = IDirect3DDevice8_DrawRectPatch(device, 71, segments, &info);
    trace_hr("define cubic rect patch", hr);
    CHECK(SUCCEEDED(hr));
    hr = IDirect3DDevice8_DrawRectPatch(device, 71, segments, NULL);
    trace_hr("replay cubic rect patch", hr);
    CHECK(SUCCEEDED(hr));
    CHECK(SUCCEEDED(IDirect3DDevice8_EndScene(device)));
    CHECK(SUCCEEDED(IDirect3DDevice8_DeletePatch(device, 71)));
    CHECK(SUCCEEDED(IDirect3DDevice8_SetStreamSource(device, 0, NULL, 0)));
    CHECK(SUCCEEDED(IDirect3DDevice8_SetVertexShader(device, D3DFVF_XYZ)));
    CHECK(SUCCEEDED(IDirect3DDevice8_DeleteVertexShader(device, layout)));
    IDirect3DVertexBuffer8_Release(vb);
    return 0;
}
