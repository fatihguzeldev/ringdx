/*
 * Build with the Windows SDK:
 *   cl /nologo /std:c11 /O2 /W4 modern11.c d3d11.lib d3dcompiler.lib
 * Cross-compile with Zig 0.14.1 from the repository root. Repeat with
 * x86_64-windows-gnu and a distinct output name for the 64-bit probe.
 *   zig cc -target x86-windows-gnu -std=c11 -O2 -Wall -Wextra -Werror tests/windows/modern11.c -o modern11-x86.exe -ld3d11 -ld3dcompiler_47
 * Run on Windows with a hardware driver and d3dcompiler_47.dll:
 *   modern11.exe 30 3 > modern11.jsonl
 * Arguments are measured samples and warmups per workload. Keep stdout
 * separate from stderr. Compare against WORKLOADS=modern-verification.
 * Times are observations, never pass thresholds. Direct3D does not expose
 * driver cache hits or allocation counts. Only application work is counted.
 */
#define WIN32_LEAN_AND_MEAN
#define COBJMACROS
#define INITGUID
#include <windows.h>
#include <d3d11.h>
#include <d3dcompiler.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define DROP(x) do { if (x) { (x)->lpVtbl->Release(x); (x) = NULL; } } while (0)
#define TRY(call) do { HRESULT result_ = (call); if (FAILED(result_)) { \
    fprintf(stderr, "%s failed with %08lx at line %d\n", #call, (unsigned long)result_, __LINE__); \
    goto done; } } while (0)
#define COUNT(a) ((UINT)(sizeof(a) / sizeof((a)[0])))
#define CODE(b) ID3D10Blob_GetBufferPointer(b), ID3D10Blob_GetBufferSize(b)

static LARGE_INTEGER frequency;

static LONGLONG ticks(void)
{
    LARGE_INTEGER now;
    QueryPerformanceCounter(&now);
    return now.QuadPart;
}

static double ms(LONGLONG delta)
{
    return 1000.0 * (double)delta / (double)frequency.QuadPart;
}

static void inspect(ID3D11Device *device, UINT level)
{
    IDXGIDevice *dxgi = NULL;
    IDXGIAdapter *adapter = NULL;
    DXGI_ADAPTER_DESC desc;
    if (SUCCEEDED(ID3D11Device_QueryInterface(device, &IID_IDXGIDevice, (void **)&dxgi))
        && SUCCEEDED(IDXGIDevice_GetAdapter(dxgi, &adapter))
        && SUCCEEDED(IDXGIAdapter_GetDesc(adapter, &desc))) {
        printf("{\"case\":\"adapter\",\"level\":%u,\"vendor\":%u,\"device\":%u,"
               "\"revision\":%u,\"dedicatedBytes\":%llu}\n", level, desc.VendorId,
               desc.DeviceId, desc.Revision, (unsigned long long)desc.DedicatedVideoMemory);
    }
    DROP(adapter);
    DROP(dxgi);
    const struct { D3D11_FEATURE type; UINT size; } features[] = {
        {D3D11_FEATURE_THREADING, sizeof(D3D11_FEATURE_DATA_THREADING)},
        {D3D11_FEATURE_DOUBLES, sizeof(D3D11_FEATURE_DATA_DOUBLES)},
        {D3D11_FEATURE_D3D11_OPTIONS, sizeof(D3D11_FEATURE_DATA_D3D11_OPTIONS)},
        {D3D11_FEATURE_D3D11_OPTIONS1, sizeof(D3D11_FEATURE_DATA_D3D11_OPTIONS1)},
        {D3D11_FEATURE_D3D11_OPTIONS2, sizeof(D3D11_FEATURE_DATA_D3D11_OPTIONS2)}
    };
    for (UINT i = 0; i < COUNT(features); ++i) {
        UINT words[64];
        const UINT len = features[i].size;
        if (len > sizeof(words)) abort();
        memset(words, 0xcd, sizeof(words));
        HRESULT bad = ID3D11Device_CheckFeatureSupport(device, features[i].type, words, len - 1);
        BOOL untouched = TRUE;
        for (UINT j = 0; j < COUNT(words); ++j) untouched &= words[j] == 0xcdcdcdcdu;
        memset(words, 0, sizeof(words));
        HRESULT hr = ID3D11Device_CheckFeatureSupport(device, features[i].type, words, len);
        printf("{\"case\":\"feature\",\"level\":%u,\"selector\":%u,\"bytes\":%u,"
               "\"hr\":%lu,\"shortHr\":%lu,\"shortUntouched\":%d,\"words\":[",
               level, features[i].type, len, (unsigned long)hr, (unsigned long)bad, untouched);
        if (SUCCEEDED(hr))
            for (UINT j = 0; j < len / sizeof(UINT); ++j) printf("%s%u", j ? "," : "", words[j]);
        puts("]}");
    }
    for (UINT format = 0; format <= 115; ++format) {
        UINT support = 0;
        D3D11_FEATURE_DATA_FORMAT_SUPPORT2 support2 = {(DXGI_FORMAT)format, 0};
        HRESULT hr = ID3D11Device_CheckFormatSupport(device, (DXGI_FORMAT)format, &support);
        HRESULT hr2 = ID3D11Device_CheckFeatureSupport(device, D3D11_FEATURE_FORMAT_SUPPORT2,
                                                       &support2, sizeof(support2));
        printf("{\"case\":\"format\",\"level\":%u,\"format\":%u,\"hr\":%lu,"
               "\"support\":%u,\"hr2\":%lu,\"support2\":%u,\"samples\":[",
               level, format, (unsigned long)hr, support, (unsigned long)hr2, support2.OutFormatSupport2);
        for (UINT count = 1; count <= 32; count *= 2) {
            UINT quality = 0;
            hr = ID3D11Device_CheckMultisampleQualityLevels(device, (DXGI_FORMAT)format, count, &quality);
            printf("%s[%u,%lu,%u]", count == 1 ? "" : ",", count, (unsigned long)hr, quality);
        }
        puts("]}");
    }
    for (UINT type = D3D11_QUERY_EVENT; type <= D3D11_QUERY_SO_OVERFLOW_PREDICATE_STREAM3; ++type) {
        D3D11_QUERY_DESC query_desc = {(D3D11_QUERY)type, 0};
        ID3D11Query *query = NULL;
        HRESULT hr = ID3D11Device_CreateQuery(device, &query_desc, &query);
        printf("{\"case\":\"query\",\"level\":%u,\"type\":%u,\"hr\":%lu,\"bytes\":%u}\n",
               level, type, (unsigned long)hr, query ? ID3D11Query_GetDataSize(query) : 0);
        DROP(query);
        if (type == D3D11_QUERY_OCCLUSION_PREDICATE || type == D3D11_QUERY_SO_OVERFLOW_PREDICATE
            || (type >= D3D11_QUERY_SO_OVERFLOW_PREDICATE_STREAM0 && (type & 1u) == 1u)) {
            ID3D11Predicate *predicate = NULL;
            hr = ID3D11Device_CreatePredicate(device, &query_desc, &predicate);
            printf("{\"case\":\"predicate\",\"level\":%u,\"type\":%u,\"hr\":%lu,\"published\":%d}\n",
                   level, type, (unsigned long)hr, predicate != NULL);
            DROP(predicate);
        }
    }
    const UINT widths[] = {2048, 2049, 4096, 4097, 8192, 8193, 16384, 16385};
    for (UINT i = 0; i < COUNT(widths); ++i) {
        D3D11_TEXTURE2D_DESC texture_desc = {
            widths[i], 1, 1, 1, DXGI_FORMAT_R8G8B8A8_UNORM, {1, 0},
            D3D11_USAGE_DEFAULT, D3D11_BIND_SHADER_RESOURCE, 0, 0
        };
        ID3D11Texture2D *texture = NULL;
        HRESULT probe = ID3D11Device_CreateTexture2D(device, &texture_desc, NULL, NULL);
        HRESULT hr = ID3D11Device_CreateTexture2D(device, &texture_desc, NULL, &texture);
        printf("{\"case\":\"extent\",\"level\":%u,\"width\":%u,\"probeHr\":%lu,"
               "\"hr\":%lu,\"published\":%d}\n", level, widths[i], (unsigned long)probe,
               (unsigned long)hr, texture != NULL);
        DROP(texture);
    }
}

/* The signed base vertex, strides, target, color and draw sizes match
 * measure_d3d11_commands. The additional stages have independent output
 * controls. The hull program stresses patches without a geometry shader. */
static const char source[] =
    "struct V{float4 p:SV_Position; float4 color:COLOR;};"
    "V vs(float4 p:POSITION,float4 c:COLOR){V v={p,c};return v;}"
    "float4 ps(V v):SV_Target{return v.color;}"
    "[maxvertexcount(3)] void gs(triangle V v[3],inout TriangleStream<V> s){"
    "s.Append(v[0]);s.Append(v[1]);s.Append(v[2]);s.RestartStrip();}"
    "struct F{float e[3]:SV_TessFactor;float inner:SV_InsideTessFactor;};"
    "F factors(InputPatch<V,3> p){F f; f.e[0]=f.e[1]=f.e[2]=f.inner=64;return f;}"
    "[domain(\"tri\")][partitioning(\"integer\")][outputtopology(\"triangle_cw\")]"
    "[outputcontrolpoints(3)][patchconstantfunc(\"factors\")]"
    "V hs(InputPatch<V,3> p,uint i:SV_OutputControlPointID){return p[i];}"
    "[domain(\"tri\")] V ds(F f,float3 b:SV_DomainLocation,const OutputPatch<V,3> p){"
    "V v; v.p=p[0].p*b.x+p[1].p*b.y+p[2].p*b.z;v.color=p[0].color;return v;}"
    "RWStructuredBuffer<uint> result:register(u0);"
    "[numthreads(4,3,5)] void cs(uint3 group:SV_GroupID,uint lane:SV_GroupIndex){"
    "uint i=60*group.x+lane;result[i]=i+1;}";

static HRESULT compile(const char *entry, const char *profile, ID3DBlob **blob)
{
    ID3DBlob *messages = NULL;
    LONGLONG start = ticks();
    HRESULT hr = D3DCompile(source, sizeof(source) - 1, "modern11", NULL, NULL, entry, profile,
                            D3DCOMPILE_ENABLE_STRICTNESS | D3DCOMPILE_OPTIMIZATION_LEVEL3,
                            0, blob, &messages);
    printf("{\"case\":\"compile\",\"stage\":\"%s\",\"hr\":%lu,\"ms\":%.6f}\n",
           entry, (unsigned long)hr, ms(ticks() - start));
    if (messages) fwrite(ID3D10Blob_GetBufferPointer(messages), 1, ID3D10Blob_GetBufferSize(messages), stderr);
    DROP(messages);
    return hr;
}

static HRESULT read_query(ID3D11DeviceContext *ctx, ID3D11Query *query, void *out, UINT size)
{
    LONGLONG start = ticks();
    for (;;) {
        HRESULT hr = ID3D11DeviceContext_GetData(ctx, (ID3D11Asynchronous *)query, out,
                                                 size, D3D11_ASYNC_GETDATA_DONOTFLUSH);
        if (hr != S_FALSE) return hr;
        if (ms(ticks() - start) > 30000.0) return HRESULT_FROM_WIN32(WAIT_TIMEOUT);
        Sleep(0);
    }
}

static HRESULT make_buffer(ID3D11Device *d, UINT size, UINT bind, UINT stride,
                           D3D11_USAGE usage, const void *initial, ID3D11Buffer **out)
{
    D3D11_BUFFER_DESC desc = {size, usage, bind,
        usage == D3D11_USAGE_STAGING ? D3D11_CPU_ACCESS_READ : 0,
        stride ? D3D11_RESOURCE_MISC_BUFFER_STRUCTURED : 0, stride};
    D3D11_SUBRESOURCE_DATA bytes = {initial, 0, 0};
    return ID3D11Device_CreateBuffer(d, &desc, initial ? &bytes : NULL, out);
}

enum kind { DRAW, TOGGLE_SCISSOR, UPDATE, COMPUTE, GEOMETRY, PATCHES };
static const struct { enum kind kind; UINT size; } cases[] = {
    {DRAW, 1000}, {DRAW, 10000}, {DRAW, 100000},
    {TOGGLE_SCISSOR, 1000}, {TOGGLE_SCISSOR, 10000}, {TOGGLE_SCISSOR, 100000},
    {UPDATE, 256}, {UPDATE, 65536}, {UPDATE, 4194304},
    {UPDATE, 4096}, {UPDATE, 262144}, {UPDATE, 16777216},
    {COMPUTE, 3}, {COMPUTE, 0}, {GEOMETRY, 16}, {PATCHES, 2}, {PATCHES, 128}
};
static const char *names[] = {"DrawIndexed", "DrawIndexedAlternating", "overlap", "dispatch", "gs", "hs_ds"};

static BOOL benchmark(ID3D11Device *d, ID3D11DeviceContext *c, UINT samples, UINT warm)
{
    BOOL ok = FALSE;
    ID3D11Texture2D *target = NULL, *pixels = NULL;
    ID3D11RenderTargetView *rtv = NULL;
    ID3D11VertexShader *vs = NULL;
    ID3D11PixelShader *ps = NULL;
    ID3D11GeometryShader *gs = NULL;
    ID3D11HullShader *hs = NULL;
    ID3D11DomainShader *ds = NULL;
    ID3D11ComputeShader *cs = NULL;
    ID3D11UnorderedAccessView *uav = NULL;
    ID3D11InputLayout *layout = NULL;
    ID3D11RasterizerState *states[2] = {NULL, NULL};
    ID3D11Buffer *vb = NULL, *ib = NULL, *data = NULL, *readback = NULL;
    ID3D11Query *queries[3] = {NULL, NULL, NULL};
    ID3DBlob *blob = NULL;
    BYTE *payload = NULL;
    const float vertices[][8] = {
        {-1, 1, .5f, 1, 0, 1, 0, 1}, {3, 1, .5f, 1, 0, 1, 0, 1}, {-1, -3, .5f, 1, 0, 1, 0, 1}
    };
    const USHORT indices[] = {1, 2, 3, 0xffff};
    const D3D11_INPUT_ELEMENT_DESC input[] = {
        {"POSITION", 0, DXGI_FORMAT_R32G32B32A32_FLOAT, 0, 0, D3D11_INPUT_PER_VERTEX_DATA, 0},
        {"COLOR", 0, DXGI_FORMAT_R32G32B32A32_FLOAT, 0, 16, D3D11_INPUT_PER_VERTEX_DATA, 0}
    };
    D3D11_TEXTURE2D_DESC tex = {2, 2, 1, 1, DXGI_FORMAT_R8G8B8A8_UNORM, {1, 0},
                                D3D11_USAGE_DEFAULT, D3D11_BIND_RENDER_TARGET, 0, 0};
    const D3D11_VIEWPORT viewport = {0, 0, 2, 2, 0, 1};
    const D3D11_RECT scissor = {0, 0, 2, 2};
    UINT stride = sizeof(vertices[0]), offset = 0;
    TRY(ID3D11Device_CreateTexture2D(d, &tex, NULL, &target));
    TRY(ID3D11Device_CreateRenderTargetView(d, (ID3D11Resource *)target, NULL, &rtv));
    tex.Usage = D3D11_USAGE_STAGING;
    tex.CPUAccessFlags = D3D11_CPU_ACCESS_READ;
    tex.BindFlags = 0;
    TRY(ID3D11Device_CreateTexture2D(d, &tex, NULL, &pixels));
    TRY(make_buffer(d, sizeof(vertices), D3D11_BIND_VERTEX_BUFFER, 0, D3D11_USAGE_IMMUTABLE, vertices, &vb));
    TRY(make_buffer(d, sizeof(indices), D3D11_BIND_INDEX_BUFFER, 0, D3D11_USAGE_IMMUTABLE, indices, &ib));
    for (UINT i = 0; i < COUNT(states); ++i) {
        D3D11_RASTERIZER_DESC raster = {.FillMode = D3D11_FILL_SOLID, .CullMode = D3D11_CULL_NONE,
                                        .DepthClipEnable = TRUE, .ScissorEnable = (BOOL)i};
        ID3D11RasterizerState *again = NULL;
        TRY(ID3D11Device_CreateRasterizerState(d, &raster, &states[i]));
        TRY(ID3D11Device_CreateRasterizerState(d, &raster, &again));
        BOOL reused = again == states[i];
        DROP(again);
        printf("{\"case\":\"stateIdentity\",\"scissor\":%u,\"reused\":%d}\n", i, reused);
        if (!reused) goto done;
    }
    const D3D11_QUERY types[] = {D3D11_QUERY_TIMESTAMP_DISJOINT, D3D11_QUERY_TIMESTAMP, D3D11_QUERY_TIMESTAMP};
    for (UINT i = 0; i < COUNT(queries); ++i) {
        D3D11_QUERY_DESC desc = {types[i], 0};
        TRY(ID3D11Device_CreateQuery(d, &desc, &queries[i]));
    }

#define SHADER(entry, type) do { \
    TRY(compile(#entry, #entry "_5_0", &blob)); \
    LONGLONG begin_ = ticks(); \
    TRY(d->lpVtbl->Create##type##Shader(d, CODE(blob), NULL, &entry)); \
    printf("{\"case\":\"createShader\",\"stage\":\"%s\",\"ms\":%.6f}\n", #entry, ms(ticks() - begin_)); \
} while (0)
    SHADER(vs, Vertex);
    TRY(d->lpVtbl->CreateInputLayout(d, input, COUNT(input), CODE(blob), &layout));
    DROP(blob);
    SHADER(ps, Pixel); DROP(blob);
    SHADER(gs, Geometry); DROP(blob);
    SHADER(hs, Hull); DROP(blob);
    SHADER(ds, Domain); DROP(blob);
    SHADER(cs, Compute); DROP(blob);
#undef SHADER
    ID3D11DeviceContext_VSSetShader(c, vs, NULL, 0);
    ID3D11DeviceContext_PSSetShader(c, ps, NULL, 0);
    ID3D11DeviceContext_CSSetShader(c, cs, NULL, 0);
    ID3D11DeviceContext_IASetInputLayout(c, layout);
    ID3D11DeviceContext_IASetVertexBuffers(c, 0, 1, &vb, &stride, &offset);
    ID3D11DeviceContext_IASetIndexBuffer(c, ib, DXGI_FORMAT_R16_UINT, 0);
    ID3D11DeviceContext_RSSetViewports(c, 1, &viewport);
    ID3D11DeviceContext_RSSetScissorRects(c, 1, &scissor);
    ID3D11DeviceContext_OMSetRenderTargets(c, 1, &rtv, NULL);

    for (UINT id = 0; id < COUNT(cases); ++id) {
        const enum kind kind = cases[id].kind;
        const UINT n = cases[id].size, size = kind == COMPUTE ? 180 * sizeof(UINT) : n;
        const BOOL buffer = kind == COMPUTE || kind == UPDATE;
        if (buffer) {
            TRY(make_buffer(d, size, kind == COMPUTE ? D3D11_BIND_UNORDERED_ACCESS : D3D11_BIND_VERTEX_BUFFER,
                            kind == COMPUTE ? 4 : 0, D3D11_USAGE_DEFAULT, NULL, &data));
            TRY(make_buffer(d, size, 0, 0, D3D11_USAGE_STAGING, NULL, &readback));
            if (kind == COMPUTE) {
                D3D11_UNORDERED_ACCESS_VIEW_DESC desc = {.Format = DXGI_FORMAT_UNKNOWN,
                    .ViewDimension = D3D11_UAV_DIMENSION_BUFFER, .Buffer = {0, 180, 0}};
                TRY(ID3D11Device_CreateUnorderedAccessView(d, (ID3D11Resource *)data, &desc, &uav));
                ID3D11DeviceContext_CSSetUnorderedAccessViews(c, 0, 1, &uav, NULL);
            } else {
                payload = malloc(2 * size);
                if (!payload) goto done;
                memset(payload, 0x41, size);
                memset(payload + size, 0x96, size);
            }
        }
        ID3D11DeviceContext_IASetPrimitiveTopology(c, kind == PATCHES
            ? D3D11_PRIMITIVE_TOPOLOGY_3_CONTROL_POINT_PATCHLIST : D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        ID3D11DeviceContext_GSSetShader(c, kind == GEOMETRY ? gs : NULL, NULL, 0);
        ID3D11DeviceContext_HSSetShader(c, kind == PATCHES ? hs : NULL, NULL, 0);
        ID3D11DeviceContext_DSSetShader(c, kind == PATCHES ? ds : NULL, NULL, 0);
        ID3D11DeviceContext_RSSetState(c, states[0]);
        for (UINT iteration = 0; iteration < samples + warm; ++iteration) {
            const float black[4] = {0, 0, 0, 0};
            const UINT zeros[4] = {0, 0, 0, 0};
            if (kind == COMPUTE) ID3D11DeviceContext_ClearUnorderedAccessViewUint(c, uav, zeros);
            if (!buffer) ID3D11DeviceContext_ClearRenderTargetView(c, rtv, black);
            ID3D11DeviceContext_Begin(c, (ID3D11Asynchronous *)queries[0]);
            ID3D11DeviceContext_End(c, (ID3D11Asynchronous *)queries[1]);
            LONGLONG start = ticks();
            if (kind == UPDATE) {
                D3D11_BOX region = {size / 4, 0, 0, size * 3 / 4, 1, 1};
                ID3D11DeviceContext_UpdateSubresource(c, (ID3D11Resource *)data, 0, NULL, payload, 0, 0);
                ID3D11DeviceContext_UpdateSubresource(c, (ID3D11Resource *)data, 0, &region, payload + size, 0, 0);
            } else if (kind == COMPUTE) {
                ID3D11DeviceContext_Dispatch(c, n, 1, 1);
            } else if (kind == PATCHES) {
                ID3D11DeviceContext_DrawInstanced(c, 3, n, 0, 0);
            } else {
                for (UINT i = 0; i < n; ++i) {
                    if (kind == TOGGLE_SCISSOR) ID3D11DeviceContext_RSSetState(c, states[i & 1]);
                    if (kind == GEOMETRY) ID3D11DeviceContext_Draw(c, 3, 0);
                    else ID3D11DeviceContext_DrawIndexed(c, 3, 0, -1);
                }
            }
            LONGLONG encoded = ticks();
            ID3D11DeviceContext_End(c, (ID3D11Asynchronous *)queries[2]);
            ID3D11DeviceContext_End(c, (ID3D11Asynchronous *)queries[0]);
            LONGLONG submitting = ticks();
            ID3D11DeviceContext_Flush(c);
            LONGLONG submitted = ticks();
            D3D11_QUERY_DATA_TIMESTAMP_DISJOINT timing = {0};
            UINT64 first = 0, last = 0;
            TRY(read_query(c, queries[0], &timing, sizeof(timing)));
            TRY(read_query(c, queries[1], &first, sizeof(first)));
            TRY(read_query(c, queries[2], &last, sizeof(last)));
            LONGLONG completed = ticks();

            /* Deliberate staging validation stays outside the timed work. */
            ID3D11Resource *from = buffer ? (ID3D11Resource *)data : (ID3D11Resource *)target;
            ID3D11Resource *to = buffer ? (ID3D11Resource *)readback : (ID3D11Resource *)pixels;
            ID3D11DeviceContext_CopyResource(c, to, from);
            D3D11_MAPPED_SUBRESOURCE map;
            TRY(ID3D11DeviceContext_Map(c, to, 0, D3D11_MAP_READ, 0, &map));
            BOOL match = TRUE;
            if (kind == COMPUTE) {
                for (UINT i = 0; i < 180; ++i) match &= ((UINT *)map.pData)[i] == (n ? i + 1 : 0);
            } else if (kind == UPDATE) {
                for (UINT i = 0; i < size; ++i)
                    match &= ((BYTE *)map.pData)[i] == ((i >= size / 4 && i < 3 * size / 4) ? 0x96 : 0x41);
            } else {
                for (UINT y = 0; y < 2; ++y)
                    for (UINT x = 0; x < 2; ++x)
                        match &= ((UINT *)((BYTE *)map.pData + y * map.RowPitch))[x] == 0xff00ff00u;
            }
            ID3D11DeviceContext_Unmap(c, to, 0);
            printf("{\"case\":\"%s\",\"size\":%u,\"iteration\":%u,\"warmup\":%d,"
                   "\"recordMs\":%.6f,\"flushMs\":%.6f,\"completionMs\":%.6f,"
                   "\"stateChanges\":%u,\"uploadBytes\":%u,\"match\":%d,\"gpuMs\":",
                   names[kind], n, iteration, iteration < warm, ms(encoded - start),
                   ms(submitted - submitting), ms(completed - submitted),
                   kind == TOGGLE_SCISSOR ? n : 0, kind == UPDATE ? size + size / 2 : 0, match);
            if (timing.Disjoint || !timing.Frequency || last < first) puts("null}");
            else printf("%.6f}\n", (double)(last - first) * 1000.0 / (double)timing.Frequency);
            if (!match) goto done;
        }
        if (uav) {
            ID3D11UnorderedAccessView *none = NULL;
            ID3D11DeviceContext_CSSetUnorderedAccessViews(c, 0, 1, &none, NULL);
        }
        DROP(uav);
        DROP(readback);
        DROP(data);
        free(payload);
        payload = NULL;
    }
    ok = TRUE;
done:
    ID3D11DeviceContext_ClearState(c);
    for (UINT i = 0; i < COUNT(queries); ++i) DROP(queries[i]);
    for (UINT i = 0; i < COUNT(states); ++i) DROP(states[i]);
    DROP(blob); DROP(data); DROP(readback); DROP(uav); DROP(layout);
    DROP(vs); DROP(ps); DROP(gs); DROP(hs); DROP(ds); DROP(cs);
    DROP(vb); DROP(ib); DROP(rtv); DROP(target); DROP(pixels);
    free(payload);
    return ok;
}

int main(int argc, char **argv)
{
    UINT samples = argc > 1 ? (UINT)strtoul(argv[1], NULL, 10) : 30;
    UINT warm = argc > 2 ? (UINT)strtoul(argv[2], NULL, 10) : 3;
    if (argc > 3 || samples == 0 || samples > 1000 || warm > 1000) {
        fprintf(stderr, "Usage: modern11.exe [samples=30] [warmups=3]\n");
        return 2;
    }
    if (!QueryPerformanceFrequency(&frequency)) return 1;
    const D3D_FEATURE_LEVEL levels[] = {
        D3D_FEATURE_LEVEL_12_1, D3D_FEATURE_LEVEL_12_0, D3D_FEATURE_LEVEL_11_1,
        D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_10_0,
        D3D_FEATURE_LEVEL_9_3, D3D_FEATURE_LEVEL_9_2, D3D_FEATURE_LEVEL_9_1
    };
    BOOL measured = FALSE, valid = TRUE;
    for (UINT i = 0; i < COUNT(levels); ++i) {
        ID3D11Device *device = NULL;
        ID3D11DeviceContext *context = NULL;
        D3D_FEATURE_LEVEL chosen = 0;
        HRESULT hr = D3D11CreateDevice(NULL, D3D_DRIVER_TYPE_HARDWARE, NULL, 0, levels + i, 1,
                                       D3D11_SDK_VERSION, &device, &chosen, &context);
        printf("{\"case\":\"device\",\"bits\":%u,\"requested\":%u,\"hr\":%lu,"
               "\"chosen\":%u,\"device\":%d,\"context\":%d}\n",
               (UINT)(8 * sizeof(void *)), levels[i], (unsigned long)hr, chosen, device != NULL, context != NULL);
        BOOL ok = TRUE;
        if (SUCCEEDED(hr)) {
            ok = device && context && chosen == levels[i];
            if (ok) inspect(device, chosen);
            if (ok && !measured && (chosen == D3D_FEATURE_LEVEL_11_1 || chosen == D3D_FEATURE_LEVEL_11_0)) {
                measured = benchmark(device, context, samples, warm);
                ok = measured;
            }
        }
        DROP(context);
        DROP(device);
        if (!ok) valid = FALSE;
    }
    if (!measured) fprintf(stderr, "No completed hardware D3D11.1/11.0 benchmark.\n");
    return valid && measured ? 0 : 1;
}
