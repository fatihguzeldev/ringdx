#if D3D_VERSION == 8
typedef IDirect3DSurface8 FillSurface;
#else
typedef IDirect3DSurface9 FillSurface;
#endif

// Keep the actual endpoint and subpixel tie masks for comparison across native drivers.
static int trace_polygon_fill(DEVICE *d, FillSurface *target, FillSurface *original, FillSurface *read) {
    const D3DRENDERSTATETYPE keys[] = {
        D3DRS_FILLMODE, D3DRS_LASTPIXEL, D3DRS_ALPHABLENDENABLE, D3DRS_SRCBLEND, D3DRS_DESTBLEND,
    };
    DWORD saved[COUNT(keys)];
    for (size_t i = 0; i < COUNT(keys); i++)
        CHECK(SUCCEEDED(d->lpVtbl->GetRenderState(d, keys[i], &saved[i])));
#if D3D_VERSION == 8
    CHECK(SUCCEEDED(IDirect3DDevice8_SetRenderTarget(d, target, NULL)));
#else
    CHECK(SUCCEEDED(IDirect3DDevice9_SetRenderTarget(d, 0, target)));
#endif
    CHECK(SUCCEEDED(d->lpVtbl->SetRenderState(d, D3DRS_ALPHABLENDENABLE, TRUE)));
    CHECK(SUCCEEDED(d->lpVtbl->SetRenderState(d, D3DRS_SRCBLEND, D3DBLEND_ONE)));
    CHECK(SUCCEEDED(d->lpVtbl->SetRenderState(d, D3DRS_DESTBLEND, D3DBLEND_ONE)));
    const struct { float x, y, z, rhw; DWORD color; } vertices[] = {
        {2, 2, .5f, 1, 0xff404040}, {7, 2, .5f, 1, 0xff404040}, {2, 7, .5f, 1, 0xff404040}
    };
    for (int pass = 0; pass < 3; pass++) {
        const DWORD fill = pass == 2 ? D3DFILL_POINT : D3DFILL_WIREFRAME;
        const BOOL last = pass != 0;
        CHECK(SUCCEEDED(d->lpVtbl->SetRenderState(d, D3DRS_FILLMODE, fill)));
        CHECK(SUCCEEDED(d->lpVtbl->SetRenderState(d, D3DRS_LASTPIXEL, last)));
        CHECK(SUCCEEDED(d->lpVtbl->Clear(d, 0, NULL, D3DCLEAR_TARGET, 0, 1, 0)));
        CHECK(SUCCEEDED(d->lpVtbl->BeginScene(d)));
        CHECK(SUCCEEDED(d->lpVtbl->DrawPrimitiveUP(d, D3DPT_TRIANGLELIST, 1, vertices, sizeof(*vertices))));
        CHECK(SUCCEEDED(d->lpVtbl->EndScene(d)));
#if D3D_VERSION == 8
        CHECK(SUCCEEDED(IDirect3DDevice8_CopyRects(d, target, NULL, 0, read, NULL)));
#else
        CHECK(SUCCEEDED(IDirect3DDevice9_GetRenderTargetData(d, target, read)));
#endif
        D3DLOCKED_RECT map;
        CHECK(SUCCEEDED(read->lpVtbl->LockRect(read, &map, NULL, D3DLOCK_READONLY)));
        printf("polygon fill=%lu lastpixel=%d blue", (unsigned long)fill, last);
        for (int y = 0; y < 8; y++) {
            const BYTE *row = (const BYTE *)map.pBits + y * map.Pitch;
            putchar(' ');
            for (int x = 0; x < 8; x++) printf("%02x", row[4*x]);
        }
        putchar('\n');
        CHECK(SUCCEEDED(read->lpVtbl->UnlockRect(read)));
    }
#if D3D_VERSION == 8
    CHECK(SUCCEEDED(IDirect3DDevice8_SetRenderTarget(d, original, NULL)));
#else
    CHECK(SUCCEEDED(IDirect3DDevice9_SetRenderTarget(d, 0, original)));
#endif
    for (size_t i = 0; i < COUNT(keys); i++)
        CHECK(SUCCEEDED(d->lpVtbl->SetRenderState(d, keys[i], saved[i])));
    return 0;
}
