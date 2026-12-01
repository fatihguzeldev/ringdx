#define COBJMACROS
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <ddraw.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

#define CHECK(call) do { HRESULT hr = (call); if (FAILED(hr)) { \
    fprintf(stderr,"%s: %08lx\n",#call,(unsigned long)hr); goto done; } } while (0)

static HRESULT WINAPI first_mode(DDSURFACEDESC *desc, void *context)
{
    unsigned *calls = context;
    ++*calls;
    printf("mode %lux%lu descriptor=%lu\n", desc->dwWidth, desc->dwHeight, desc->dwSize);
    return DDENUMRET_CANCEL;
}

int main(void)
{
    IDirectDraw *dd = NULL;
    IDirectDraw2 *dd2 = NULL;
    IDirectDrawSurface *base = NULL;
    IDirectDrawSurface2 *v2 = NULL;
    IDirectDrawSurface3 *v3 = NULL;
    IDirectDrawSurface4 *v4 = NULL;
    IUnknown *creator = NULL, *a = NULL, *b = NULL;
    int status = 1;
    unsigned calls = 0;
    CHECK(DirectDrawCreate(NULL,&dd,NULL));
    CHECK(IDirectDraw_QueryInterface(dd,&IID_IDirectDraw2,(void **)&dd2));
    CHECK(IDirectDraw2_SetCooperativeLevel(dd2,NULL,DDSCL_NORMAL));
    CHECK(IDirectDraw2_EnumDisplayModes(dd2,0,NULL,&calls,first_mode));
    if (calls != 1) goto done;
    DDSURFACEDESC desc = {.dwSize=sizeof(desc),.dwFlags=DDSD_CAPS|DDSD_WIDTH|DDSD_HEIGHT,
                          .dwWidth=15,.dwHeight=7};
    desc.ddsCaps.dwCaps = DDSCAPS_SYSTEMMEMORY|DDSCAPS_OFFSCREENPLAIN;
    CHECK(IDirectDraw2_CreateSurface(dd2,&desc,&base,NULL));
    CHECK(IDirectDrawSurface_QueryInterface(base,&IID_IDirectDrawSurface2,(void **)&v2));
    CHECK(IDirectDrawSurface_QueryInterface(base,&IID_IDirectDrawSurface3,(void **)&v3));
    CHECK(IDirectDrawSurface_QueryInterface(base,&IID_IDirectDrawSurface4,(void **)&v4));
    CHECK(IDirectDrawSurface_QueryInterface(base,&IID_IUnknown,(void **)&a));
    CHECK(IDirectDrawSurface4_QueryInterface(v4,&IID_IUnknown,(void **)&b));
    CHECK(IDirectDrawSurface2_GetDDInterface(v2,(void **)&creator));
    printf("surface identity equal=%d creating interface equal=%d\n",a==b,creator==(IUnknown*)dd2);
    if (a!=b || creator!=(IUnknown *)dd2) goto done;
    struct { DDSURFACEDESC2 fields; uint32_t guard; } extended = {
        .fields.dwSize=sizeof(DDSURFACEDESC2),.guard=0x12345678
    };
    CHECK(IDirectDrawSurface4_GetSurfaceDesc(v4,&extended.fields));
    if (extended.fields.dwWidth!=15 || extended.fields.dwHeight!=7 || extended.guard!=0x12345678) goto done;
    RECT rect = {2,1,3,2};
    DDSURFACEDESC legacy_lock = {.dwSize=sizeof(legacy_lock)};
    CHECK(IDirectDrawSurface3_Lock(v3,&rect,&legacy_lock,DDLOCK_WAIT,NULL));
    *(unsigned char *)legacy_lock.lpSurface=0x57;
    CHECK(IDirectDrawSurface3_Unlock(v3,legacy_lock.lpSurface));
    DDSURFACEDESC2 modern_lock = {.dwSize=sizeof(modern_lock)};
    CHECK(IDirectDrawSurface4_Lock(v4,&rect,&modern_lock,DDLOCK_READONLY|DDLOCK_WAIT,NULL));
    unsigned char value=*(unsigned char *)modern_lock.lpSurface;
    CHECK(IDirectDrawSurface4_Unlock(v4,&rect));
    printf("locked byte=%02x pitch=%ld legacy=%zu extended=%zu\n",value,modern_lock.lPitch,sizeof(desc),sizeof(modern_lock));
    status=value!=0x57;
done:
    if(b) IUnknown_Release(b);
    if(a) IUnknown_Release(a);
    if(creator) IUnknown_Release(creator);
    if(v4) IDirectDrawSurface4_Release(v4);
    if(v3) IDirectDrawSurface3_Release(v3);
    if(v2) IDirectDrawSurface2_Release(v2);
    if(base) IDirectDrawSurface_Release(base);
    if(dd2) IDirectDraw2_Release(dd2);
    if(dd) IDirectDraw_Release(dd);
    return status;
}
