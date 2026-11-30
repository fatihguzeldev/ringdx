// Compile with -DDIRECT3D_VERSION_NUMBER=8 and =9 for both i686 and x86_64 Windows.
#include <stddef.h>
#if DIRECT3D_VERSION_NUMBER == 8
#include <d3d8.h>
typedef D3DCAPS8 Caps;
typedef D3DADAPTER_IDENTIFIER8 Identifier;
#elif DIRECT3D_VERSION_NUMBER == 9
#include <d3d9.h>
typedef D3DCAPS9 Caps;
typedef D3DADAPTER_IDENTIFIER9 Identifier;
#else
#error Specify DIRECT3D_VERSION_NUMBER=8 or 9
#endif

#define OFFSET(type, member, expected) _Static_assert(offsetof(type, member) == (expected), #type "." #member)
#define SIZE(type, expected) _Static_assert(sizeof(type) == (expected), #type)
#define X64 (sizeof(void *) == 8)
#define NINE (DIRECT3D_VERSION_NUMBER == 9)
#define HWND_OFFSET (NINE ? X64 ? 32 : 28 : 24)
#define AFTER_HWND (HWND_OFFSET + sizeof(void *))
#define DRIVER_VERSION (NINE ? 1056 : 1024)

SIZE(D3DPRESENT_PARAMETERS, NINE ? X64 ? 64 : 56 : X64 ? 56 : 52);
OFFSET(D3DPRESENT_PARAMETERS, BackBufferWidth, 0);
OFFSET(D3DPRESENT_PARAMETERS, BackBufferHeight, 4);
OFFSET(D3DPRESENT_PARAMETERS, BackBufferFormat, 8);
OFFSET(D3DPRESENT_PARAMETERS, BackBufferCount, 12);
OFFSET(D3DPRESENT_PARAMETERS, MultiSampleType, 16);
OFFSET(D3DPRESENT_PARAMETERS, SwapEffect, NINE ? 24 : 20);
OFFSET(D3DPRESENT_PARAMETERS, hDeviceWindow, HWND_OFFSET);
OFFSET(D3DPRESENT_PARAMETERS, Windowed, AFTER_HWND);
OFFSET(D3DPRESENT_PARAMETERS, EnableAutoDepthStencil, AFTER_HWND + 4);
OFFSET(D3DPRESENT_PARAMETERS, AutoDepthStencilFormat, AFTER_HWND + 8);
OFFSET(D3DPRESENT_PARAMETERS, Flags, AFTER_HWND + 12);
OFFSET(D3DPRESENT_PARAMETERS, FullScreen_RefreshRateInHz, AFTER_HWND + 16);
SIZE(D3DDEVICE_CREATION_PARAMETERS, X64 ? 24 : 16);
OFFSET(D3DDEVICE_CREATION_PARAMETERS, hFocusWindow, 8);
OFFSET(D3DDEVICE_CREATION_PARAMETERS, BehaviorFlags, 8 + sizeof(void *));
SIZE(D3DDISPLAYMODE, 16);
OFFSET(D3DDISPLAYMODE, Format, 12);
SIZE(Identifier, (NINE ? 1100 : 1068) + (X64 ? 4 : 0));
OFFSET(Identifier, Description, 512);
OFFSET(Identifier, DriverVersion, DRIVER_VERSION);
OFFSET(Identifier, VendorId, DRIVER_VERSION + 8);
OFFSET(Identifier, DeviceIdentifier, DRIVER_VERSION + 24);
OFFSET(Identifier, WHQLLevel, DRIVER_VERSION + 40);
SIZE(Caps, NINE ? 304 : 212);
OFFSET(Caps, PresentationIntervals, 20);
OFFSET(Caps, PrimitiveMiscCaps, 32);
OFFSET(Caps, TextureCaps, 60);
OFFSET(Caps, MaxTextureWidth, 88);
OFFSET(Caps, MaxUserClipPlanes, 164);
OFFSET(Caps, MaxPointSize, 176);
OFFSET(Caps, MaxStreams, 188);
OFFSET(Caps, VertexShaderVersion, 196);
OFFSET(Caps, MaxVertexShaderConst, 200);
OFFSET(Caps, PixelShaderVersion, 204);
#if DIRECT3D_VERSION_NUMBER == 9
OFFSET(D3DPRESENT_PARAMETERS, MultiSampleQuality, 20);
OFFSET(D3DPRESENT_PARAMETERS, PresentationInterval, AFTER_HWND + 20);
OFFSET(Identifier, DeviceName, 1024);
OFFSET(Caps, NumberOfAdaptersInGroup, 232);
OFFSET(Caps, NumSimultaneousRTs, 240);
OFFSET(Caps, VS20Caps, 248);
OFFSET(Caps, PS20Caps, 264);
OFFSET(Caps, MaxPixelShader30InstructionSlots, 300);
SIZE(D3DDISPLAYMODEEX, 24);
OFFSET(D3DDISPLAYMODEEX, Width, 4);
OFFSET(D3DDISPLAYMODEEX, ScanLineOrdering, 20);
SIZE(D3DDISPLAYMODEFILTER, 12);
OFFSET(D3DDISPLAYMODEFILTER, ScanLineOrdering, 8);
SIZE(LUID, 8);
OFFSET(LUID, HighPart, 4);
#else
OFFSET(D3DPRESENT_PARAMETERS, FullScreen_PresentationInterval, AFTER_HWND + 20);
OFFSET(Caps, MaxPixelShaderValue, 208);
#endif
