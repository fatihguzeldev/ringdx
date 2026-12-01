#define COBJMACROS
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <ddraw.h>
#include <stdio.h>

#define CHECK(call) do { HRESULT hr_ = (call); if (FAILED(hr_)) { \
    fprintf(stderr, "%s: %08lx\n", #call, (unsigned long)hr_); goto done; } } while (0)

struct children { unsigned count; int mismatch; };

static HRESULT WINAPI visit_face(IDirectDrawSurface7 *surface, DDSURFACEDESC2 *d, void *context)
{
    static const DWORD expected[] = {DDSCAPS2_CUBEMAP_NEGATIVEZ, DDSCAPS2_CUBEMAP_POSITIVEZ,
        DDSCAPS2_CUBEMAP_NEGATIVEY, DDSCAPS2_CUBEMAP_POSITIVEY, DDSCAPS2_CUBEMAP_NEGATIVEX,
        DDSCAPS2_CUBEMAP_POSITIVEX | DDSCAPS2_MIPMAPSUBLEVEL};
    struct children *s = context;
    unsigned n = s->count++;
    DWORD size = n == 5 ? 4 : 8;
    printf("child %u %lux%lu levels=%lu caps=%08lx:%08lx\n", n, d->dwWidth,
        d->dwHeight, d->dwMipMapCount, d->ddsCaps.dwCaps, d->ddsCaps.dwCaps2);
    if (n >= 6 || d->dwSize != sizeof(*d) || d->dwWidth != size || d->dwHeight != size
            || d->dwMipMapCount != (n == 5 ? 3u : 4u)
            || d->ddsCaps.dwCaps != (DDSCAPS_COMPLEX | DDSCAPS_TEXTURE | DDSCAPS_MIPMAP | DDSCAPS_SYSTEMMEMORY)
            || d->ddsCaps.dwCaps2 != (DDSCAPS2_CUBEMAP | expected[n]))
        s->mismatch = 1;
    IDirectDrawSurface7_Release(surface);
    return s->mismatch ? DDENUMRET_CANCEL : DDENUMRET_OK;
}

int main(void)
{
    IDirectDraw7 *dd = NULL;
    IDirectDrawSurface7 *root = NULL, *face = NULL, *mip = NULL;
    IDirectDrawSurface4 *v4 = NULL;
    struct children children = {0};
    DDSURFACEDESC2 d = {.dwSize = sizeof(d), .dwFlags = DDSD_CAPS | DDSD_WIDTH | DDSD_HEIGHT | DDSD_PIXELFORMAT,
        .dwWidth = 8, .dwHeight = 8,
        .ddpfPixelFormat = {.dwSize = sizeof(DDPIXELFORMAT), .dwFlags = DDPF_RGB,
            .dwRGBBitCount = 16, .dwRBitMask = 0xf800, .dwGBitMask = 0x07e0, .dwBBitMask = 0x001f},
        .ddsCaps = {.dwCaps = DDSCAPS_SYSTEMMEMORY | DDSCAPS_COMPLEX | DDSCAPS_MIPMAP | DDSCAPS_TEXTURE,
            .dwCaps2 = DDSCAPS2_CUBEMAP | DDSCAPS2_CUBEMAP_ALLFACES}};
    int result = 1;
    CHECK(DirectDrawCreateEx(NULL, (void **)&dd, &IID_IDirectDraw7, NULL));
    CHECK(IDirectDraw7_SetCooperativeLevel(dd, NULL, DDSCL_NORMAL));
    HRESULT hr = IDirectDraw7_CreateSurface(dd, &d, &root, NULL);
    if (FAILED(hr)) {
        fprintf(stderr, "cube creation unavailable: %08lx\n", (unsigned long)hr);
        result = 77;
        goto done;
    }
    CHECK(IDirectDrawSurface7_EnumAttachedSurfaces(root, &children, visit_face));
    if (children.count != 6 || children.mismatch) goto done;
    DDSCAPS2 requested = {.dwCaps2 = DDSCAPS2_CUBEMAP_NEGATIVEZ};
    CHECK(IDirectDrawSurface7_GetAttachedSurface(root, &requested, &face));
    requested.dwCaps2 = DDSCAPS2_MIPMAPSUBLEVEL;
    CHECK(IDirectDrawSurface7_GetAttachedSurface(face, &requested, &mip));
    CHECK(IDirectDrawSurface7_QueryInterface(mip, &IID_IDirectDrawSurface4, (void **)&v4));
    IDirectDrawSurface7_Release(mip); mip = NULL;
    IDirectDrawSurface7_Release(face); face = NULL;
    IDirectDrawSurface7_Release(root); root = NULL;
    DDSURFACEDESC2 held = {.dwSize = sizeof(held)};
    CHECK(IDirectDrawSurface4_GetSurfaceDesc(v4, &held));
    printf("retained mip %lux%lu levels=%lu caps2=%08lx\n",
        held.dwWidth, held.dwHeight, held.dwMipMapCount, held.ddsCaps.dwCaps2);
    result = !(held.dwWidth == 4 && held.dwHeight == 4 && held.dwMipMapCount == 3
        && held.ddsCaps.dwCaps2 == (DDSCAPS2_MIPMAPSUBLEVEL | DDSCAPS2_CUBEMAP | DDSCAPS2_CUBEMAP_NEGATIVEZ));
done:
    if (v4) IDirectDrawSurface4_Release(v4);
    if (mip) IDirectDrawSurface7_Release(mip);
    if (face) IDirectDrawSurface7_Release(face);
    if (root) IDirectDrawSurface7_Release(root);
    if (dd) IDirectDraw7_Release(dd);
    return result;
}
