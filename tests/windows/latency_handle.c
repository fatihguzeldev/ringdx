// R32.09. Link -ld3d11 -ldxgi -ldxguid -luuid -luser32.
// --observe-loss also waits for the harness to signal an actual device loss.
// The guest never resets the driver or simulates a loss by closing a handle.
#include "guest_trace.h"
#include <d3d11.h>
#include <dxgi1_3.h>

static HRESULT present(ID3D11Device *device, ID3D11DeviceContext *context, IDXGISwapChain2 *chain,
                       BOOL visible)
{
    HRESULT hr;
    ID3D11Texture2D *back = NULL;
    ID3D11RenderTargetView *view = NULL;
    UINT before = 0, after = 0;
    const float color[4] = {0.15f, 0.5f, 0.75f, 1};
    CALL(IDXGISwapChain2_GetBuffer(chain, 0, &IID_ID3D11Texture2D, (void **)&back));
    CALL(ID3D11Device_CreateRenderTargetView(device, (ID3D11Resource *)back, NULL, &view));
    ID3D11DeviceContext_ClearRenderTargetView(context, view, color);
    CALL(IDXGISwapChain2_GetLastPresentCount(chain, &before));
    CALL(IDXGISwapChain2_Present(chain, 0, 0));
    HRESULT shown = hr;
    CALL(IDXGISwapChain2_GetLastPresentCount(chain, &after));
    printf("visible=%d before=%u after=%u\n", visible, before, after);
    if (visible)
        CHECK(shown == S_OK && after > before);
done:
    DROP(view);
    DROP(back);
    return hr;
}

int main(int argc, char **argv)
{
    trace_start();
    int result = 1;
    HRESULT hr;
    ID3D11Device *device = NULL;
    ID3D11DeviceContext *context = NULL;
    IDXGIDevice *binding = NULL;
    IDXGIAdapter *adapter = NULL;
    IDXGIFactory2 *factory = NULL;
    IDXGISwapChain1 *base = NULL;
    IDXGISwapChain2 *chain = NULL;
    HANDLE event = NULL;
    HWND w = CreateWindowW(L"STATIC", L"", WS_POPUP | WS_VISIBLE, 20, 20, 128, 128, NULL, NULL,
                           GetModuleHandleW(NULL), NULL);
    CHECK(w);
    UpdateWindow(w);
    CALL(D3D11CreateDevice(NULL, D3D_DRIVER_TYPE_HARDWARE, NULL, 0, NULL, 0, D3D11_SDK_VERSION, &device, NULL,
                           &context));
    CALL(ID3D11Device_QueryInterface(device, &IID_IDXGIDevice, (void **)&binding));
    CALL(IDXGIDevice_GetAdapter(binding, &adapter));
    CALL(IDXGIAdapter_GetParent(adapter, &IID_IDXGIFactory2, (void **)&factory));
    const UINT flags = DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT;
    DXGI_SWAP_CHAIN_DESC1 desc = {.Width = 128,
                                  .Height = 128,
                                  .Format = DXGI_FORMAT_R8G8B8A8_UNORM,
                                  .SampleDesc = {1, 0},
                                  .BufferUsage = DXGI_USAGE_RENDER_TARGET_OUTPUT,
                                  .BufferCount = 3,
                                  .SwapEffect = DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                                  .AlphaMode = DXGI_ALPHA_MODE_IGNORE,
                                  .Flags = flags};
    CALL(IDXGIFactory2_CreateSwapChainForHwnd(factory, (IUnknown *)device, w, &desc, NULL, NULL, &base));
    CALL(IDXGISwapChain1_QueryInterface(base, &IID_IDXGISwapChain2, (void **)&chain));
    DROP(base);
    CALL(IDXGISwapChain2_SetMaximumFrameLatency(chain, 1));
    event = IDXGISwapChain2_GetFrameLatencyWaitableObject(chain);
    CHECK(event && event != INVALID_HANDLE_VALUE);
    DWORD status = WaitForSingleObject(event, 5000);
    printf("handle=%p wait=%08lx\n", event, status);
    CHECK(status == WAIT_OBJECT_0);
    CHECK(CloseHandle(event));
    event = NULL;
    printf("guest CloseHandle complete\n");
    CALL(present(device, context, chain, TRUE));
    ShowWindow(w, SW_MINIMIZE);
    CALL(present(device, context, chain, FALSE));
    ShowWindow(w, SW_RESTORE);
    UpdateWindow(w);
    const UINT sides[] = {96, 64, 128};
    for (unsigned i = 0; i < ARRAYSIZE(sides); ++i)
    {
        ID3D11DeviceContext_ClearState(context);
        ID3D11DeviceContext_Flush(context);
        CALL(IDXGISwapChain2_ResizeBuffers(chain, 3, sides[i], sides[i], DXGI_FORMAT_UNKNOWN, flags));
        DXGI_SWAP_CHAIN_DESC1 current;
        CALL(IDXGISwapChain2_GetDesc1(chain, &current));
        printf("resized=%u x %u flags=%08x\n", current.Width, current.Height, current.Flags);
        CHECK(current.Width == sides[i] && current.Height == sides[i] && (current.Flags & flags));
        CALL(present(device, context, chain, TRUE));
    }
    CHECK(ID3D11Device_GetDeviceRemovedReason(device) == S_OK);
    if (argc == 2 && strcmp(argv[1], "--observe-loss") == 0)
    {
        printf("awaiting external device loss\n");
        for (unsigned i = 0; i < 3000 && SUCCEEDED(ID3D11Device_GetDeviceRemovedReason(device)); ++i)
            Sleep(10);
        HRESULT removed = ID3D11Device_GetDeviceRemovedReason(device);
        if (SUCCEEDED(removed))
        {
            result = UNAVAILABLE;
            goto done;
        }
        hr = IDXGISwapChain2_Present(chain, 0, 0);
        printf("removed=%08lx present=%08lx\n", (ULONG)removed, (ULONG)hr);
        CHECK(hr == DXGI_ERROR_DEVICE_REMOVED || hr == DXGI_ERROR_DEVICE_RESET);
    }
    result = 0;
done:
    if (event && event != INVALID_HANDLE_VALUE)
        CloseHandle(event);
    DROP(chain);
    DROP(base);
    DROP(factory);
    DROP(adapter);
    DROP(binding);
    DROP(context);
    DROP(device);
    if (w)
        DestroyWindow(w);
    return result;
}
