// Included by the D3D8/9 native fixture after the version-specific device types.
static int copy_presents(DEVICE *device, D3DPRESENT_PARAMETERS params) {
    HWND override = CreateWindowA("STATIC", "ringdx copy", WS_POPUP, 0, 0, 32, 16,
                                  NULL, NULL, GetModuleHandle(NULL), NULL);
    CHECK(override);
    params.BackBufferWidth = 16;
    params.BackBufferHeight = 8;
    params.BackBufferCount = 1;
    params.Flags = D3DPRESENTFLAG_LOCKABLE_BACKBUFFER;
#if D3D_VERSION == 8
    params.SwapEffect = D3DSWAPEFFECT_COPY_VSYNC;
    params.FullScreen_PresentationInterval = D3DPRESENT_INTERVAL_DEFAULT;
    IDirect3DSwapChain8 *chain = NULL;
    IDirect3DSurface8 *back = NULL;
    HRESULT hr = IDirect3DDevice8_CreateAdditionalSwapChain(device, &params, &chain);
    trace_hr("CreateAdditionalSwapChain(COPY_VSYNC)", hr);
    CHECK(hr == D3D_OK && chain);
    CHECK(SUCCEEDED(IDirect3DSwapChain8_GetBackBuffer(chain, 0, D3DBACKBUFFER_TYPE_MONO, &back)));
#else
    params.SwapEffect = D3DSWAPEFFECT_COPY;
    params.PresentationInterval = D3DPRESENT_INTERVAL_IMMEDIATE;
    IDirect3DSwapChain9 *chain = NULL;
    IDirect3DSurface9 *back = NULL;
    HRESULT hr = IDirect3DDevice9_CreateAdditionalSwapChain(device, &params, &chain);
    trace_hr("CreateAdditionalSwapChain(COPY)", hr);
    CHECK(hr == D3D_OK && chain);
    CHECK(SUCCEEDED(IDirect3DSwapChain9_GetBackBuffer(chain, 0, D3DBACKBUFFER_TYPE_MONO, &back)));
#endif
    D3DLOCKED_RECT lock;
    CHECK(SUCCEEDED(back->lpVtbl->LockRect(back, &lock, NULL, 0)));
    ((BYTE *)lock.pBits)[0] = 0x63;
    CHECK(SUCCEEDED(back->lpVtbl->UnlockRect(back)));
    RECT source = {-1, 0, 9, 8}, destination = {-2, 0, 18, 8};
#if D3D_VERSION == 8
    hr = IDirect3DSwapChain8_Present(chain, &source, &destination, override, NULL);
#else
    hr = IDirect3DSwapChain9_Present(chain, &source, &destination, override, NULL, 0);
#endif
    trace_hr("copy present(clipped source/destination, override)", hr);
    CHECK(SUCCEEDED(hr));
    CHECK(SUCCEEDED(back->lpVtbl->LockRect(back, &lock, NULL, D3DLOCK_READONLY)));
    CHECK(((BYTE *)lock.pBits)[0] == 0x63);
    CHECK(SUCCEEDED(back->lpVtbl->UnlockRect(back)));
    back->lpVtbl->Release(back);
    chain->lpVtbl->Release(chain);
    DestroyWindow(override);
    return 0;
}
