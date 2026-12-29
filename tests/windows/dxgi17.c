// Build in both x86 and x64 developer prompts with the SDK containing dxgi1_7.h.
// cl /W4 /std:c11 dxgi17.c dxgi.lib d3d11.lib user32.lib
// Run "ver" and dxgi17.exe on the same desktop. Keep unavailable IIDs in the trace.
#define COBJMACROS
#include <windows.h>
#include <initguid.h>
#include <d3d11.h>
#include <dxgi1_7.h>
#include <stddef.h>
#include <stdio.h>

_Static_assert(sizeof(DXGI_ADAPTER_DESC4) == (sizeof(void *) == 8 ? 320 : 304), "desc4");
_Static_assert(offsetof(DXGI_ADAPTER_DESC4, AdapterLuid) == 272 + 3 * sizeof(void *), "luid");
_Static_assert(offsetof(DXGI_ADAPTER_DESC4, Flags) == 280 + 3 * sizeof(void *), "flags");
_Static_assert(sizeof(DXGI_SWAP_CHAIN_DESC2) == 52, "desc2");
_Static_assert(offsetof(DXGI_SWAP_CHAIN_DESC2, ColorSpace) == 48, "color space");
_Static_assert(offsetof(IDXGISwapChain5Vtbl, ResizeBuffers2) == 43 * sizeof(void *), "slot");
_Static_assert(offsetof(IDXGIFactory8Vtbl, CreateSwapChainForHwnd1) == 32 * sizeof(void *), "slot");

static HRESULT report(const char *call, HRESULT hr) {
    printf("%s 0x%08lx\n", call, (unsigned long) hr);
    return hr;
}

static void check_chain(IDXGISwapChain5 *chain) {
    DXGI_SWAP_CHAIN_DESC2 desc;
    if (FAILED(report("GetDesc2", IDXGISwapChain5_GetDesc2(chain, &desc)))) return;
    printf("desc %ux%u format %u color %u getter %u\n",
           desc.Width, desc.Height, desc.Format, desc.ColorSpace,
           IDXGISwapChain5_GetColorSpace1(chain));
    report("ResizeBuffers2", IDXGISwapChain5_ResizeBuffers2(chain, 2, 96, 64,
           desc.Format, 0, NULL, NULL, desc.ColorSpace));
    report("Present(test)", IDXGISwapChain5_Present(chain, 0, DXGI_PRESENT_TEST));
}

static void check_target(IDXGIFactory8 *factory, HWND hwnd, IUnknown *receiver,
                         DXGI_FORMAT format, DXGI_COLOR_SPACE_TYPE color) {
    DXGI_SWAP_CHAIN_DESC2 desc = {0};
    IDXGISwapChain5 *chain = NULL;
    desc.Width = desc.Height = 64;
    desc.Format = format;
    desc.ColorSpace = color;
    desc.SampleDesc.Count = 1;
    desc.BufferUsage = DXGI_USAGE_RENDER_TARGET_OUTPUT;
    desc.BufferCount = 2;
    desc.SwapEffect = DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL;
    desc.AlphaMode = DXGI_ALPHA_MODE_IGNORE;
    if (SUCCEEDED(report("CreateSwapChainForHwnd1", IDXGIFactory8_CreateSwapChainForHwnd1(
            factory, receiver, hwnd, &desc, NULL, NULL, &chain)))) {
        check_chain(chain);
        IDXGISwapChain5_Release(chain);
    }
}

int main(void) {
    IDXGIFactory2 *factory = NULL;
    IDXGIFactory8 *factory8 = NULL;
    IDXGIFactoryMedia2 *media = NULL;
    IDXGISwapChain1 *legacy = NULL;
    IDXGISwapChain5 *chain = NULL;
    ID3D11Device *device = NULL;
    DXGI_SWAP_CHAIN_DESC1 desc = {0};
    HWND hwnd = CreateWindowW(L"STATIC", L"DXGI", WS_OVERLAPPEDWINDOW,
                              0, 0, 128, 128, NULL, NULL, NULL, NULL);
    printf("pointer bits %u\n", (unsigned)(8 * sizeof(void *)));
    if (!hwnd) return 1;
    if (FAILED(report("CreateDXGIFactory2", CreateDXGIFactory2(
            0, &IID_IDXGIFactory2, (void **)&factory)))) goto done;
    report("QI Factory8", IDXGIFactory2_QueryInterface(factory, &IID_IDXGIFactory8,
                                                       (void **)&factory8));
    report("QI FactoryMedia2", IDXGIFactory2_QueryInterface(factory, &IID_IDXGIFactoryMedia2,
                                                            (void **)&media));
    if (FAILED(report("D3D11CreateDevice", D3D11CreateDevice(NULL, D3D_DRIVER_TYPE_HARDWARE,
            NULL, 0, NULL, 0, D3D11_SDK_VERSION, &device, NULL, NULL)))) goto done;
    desc.Width = desc.Height = 64;
    desc.Format = DXGI_FORMAT_R8G8B8A8_UNORM;
    desc.SampleDesc.Count = 1;
    desc.BufferUsage = DXGI_USAGE_RENDER_TARGET_OUTPUT;
    desc.BufferCount = 2;
    desc.SwapEffect = DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL;
    desc.AlphaMode = DXGI_ALPHA_MODE_IGNORE;
    if (SUCCEEDED(report("CreateSwapChainForHwnd", IDXGIFactory2_CreateSwapChainForHwnd(
            factory, (IUnknown *)device, hwnd, &desc, NULL, NULL, &legacy)))) {
        if (SUCCEEDED(report("legacy QI SwapChain5", IDXGISwapChain1_QueryInterface(
                legacy, &IID_IDXGISwapChain5, (void **)&chain)))) {
            check_chain(chain);
            IDXGISwapChain5_Release(chain);
        }
        IDXGISwapChain1_Release(legacy);
    }
    if (factory8) {
        puts("receiver Factory2");
        check_target(factory8, hwnd, (IUnknown *)factory, desc.Format,
                     DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709);
        puts("receiver D3D11 SDR");
        check_target(factory8, hwnd, (IUnknown *)device, desc.Format,
                     DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709);
        puts("receiver D3D11 float");
        check_target(factory8, hwnd, (IUnknown *)device, DXGI_FORMAT_R16G16B16A16_FLOAT,
                     DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709);
    }
done:
    if (device) ID3D11Device_Release(device);
    if (media) IDXGIFactoryMedia2_Release(media);
    if (factory8) IDXGIFactory8_Release(factory8);
    if (factory) IDXGIFactory2_Release(factory);
    DestroyWindow(hwnd);
    return device ? 0 : 1;
}
