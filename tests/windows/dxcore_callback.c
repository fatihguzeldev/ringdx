// R37.10. Link -luuid. Each case executes in a separate child. The negative
// case intentionally releases the last adapter reference before unregistering.
// Run only as a conformance probe in a disposable Windows or Ring3 session.
//
// DXCore ships C++ declarations only. The C prefix layouts below follow
// https://github.com/microsoft/DirectX-Headers/blob/main/include/directx/dxcore_interface.h
// https://learn.microsoft.com/windows/win32/dxcore/dxcore_interface/nf-dxcore_interface-idxcoreadapterfactory-unregistereventnotification
#include "guest_trace.h"
#include <stddef.h>
#include <stdint.h>
#include <wchar.h>

static const GUID factory_iid = {0x78ee5945, 0xc36e, 0x4b13, {0xa6, 0x69, 0, 0x5d, 0xd1, 0x1c, 0x0f, 0x06}};
static const GUID list_iid = {0x526c7776, 0x40e9, 0x459b, {0xb7, 0x11, 0xf3, 0x2a, 0xd7, 0x6d, 0xfc, 0x28}};
static const GUID adapter_iid = {
    0xf0db4c7f, 0xfe5a, 0x42a2, {0xbd, 0x62, 0xf2, 0xa6, 0xcf, 0x6f, 0xc8, 0x3e}};
static const GUID graphics = {0x8c47866b, 0x7583, 0x450d, {0xf0, 0xf0, 0x6b, 0xad, 0xa8, 0x95, 0xaf, 0x4b}};

typedef void(STDMETHODCALLTYPE *Callback)(UINT, IUnknown *, void *);
typedef struct Factory Factory;
typedef struct List List;
struct Factory
{
    const struct
    {
        IUnknownVtbl base;
        HRESULT(STDMETHODCALLTYPE *create_list)(Factory *, UINT, const GUID *, REFIID, void **);
        HRESULT(STDMETHODCALLTYPE *by_luid)(Factory *, const LUID *, REFIID, void **);
        BYTE(STDMETHODCALLTYPE *supports)(Factory *, UINT);
        HRESULT(STDMETHODCALLTYPE *subscribe)(Factory *, IUnknown *, UINT, Callback, void *, UINT *);
        HRESULT(STDMETHODCALLTYPE *unsubscribe)(Factory *, UINT);
    } *v;
};
struct List
{
    const struct
    {
        IUnknownVtbl base;
        HRESULT(STDMETHODCALLTYPE *get)(List *, UINT, REFIID, void **);
        UINT(STDMETHODCALLTYPE *count)(List *);
    } *v;
};
_Static_assert(sizeof(IUnknownVtbl) == 3 * sizeof(void *), "IUnknown slot alignment");
_Static_assert(sizeof(*((Factory *)0)->v) == 8 * sizeof(void *), "DXCore factory slots");
_Static_assert(sizeof(*((List *)0)->v) == 5 * sizeof(void *), "DXCore list prefix");

enum
{
    SELF = 1,
    OTHER = 2,
    EARLY = 3,
    BUDGET = 2
};
static struct
{
    Factory *factory;
    IUnknown *adapter;
    UINT mode, cookie;
    HANDLE entered, attempt, unregistered, finished;
    volatile LONG calls, error;
    HRESULT removed;
} state;

static DWORD WINAPI unregister_thread(void *unused)
{
    (void)unused;
    if (WaitForSingleObject(state.entered, 6000) != WAIT_OBJECT_0)
        return 1;
    printf("unregister start tid=%lu\n", GetCurrentThreadId());
    SetEvent(state.attempt);
    state.removed = state.factory->v->unsubscribe(state.factory, state.cookie);
    SetEvent(state.unregistered);
    printf("unregister returned hr=%08lx\n", (ULONG)state.removed);
    return FAILED(state.removed);
}

static void STDMETHODCALLTYPE on_budget(UINT notification, IUnknown *object, void *context)
{
    LONG index = InterlockedIncrement(&state.calls);
    printf("callback=%ld tid=%lu type=%u cookie=%u\n", index, GetCurrentThreadId(), notification,
           state.cookie);
    IUnknown *a = NULL, *b = NULL;
    if (context != &state || !object || notification != BUDGET || !state.cookie ||
        FAILED(IUnknown_QueryInterface(object, &IID_IUnknown, (void **)&a)) ||
        FAILED(IUnknown_QueryInterface(state.adapter, &IID_IUnknown, (void **)&b)) || a != b)
        InterlockedExchange(&state.error, 1);
    DROP(a);
    DROP(b);
    if (index != 1)
        return;
    if (state.mode == SELF)
    {
        state.removed = state.factory->v->unsubscribe(state.factory, state.cookie);
        printf("self unregister hr=%08lx\n", (ULONG)state.removed);
    }
    else
    {
        SetEvent(state.entered);
        if (WaitForSingleObject(state.attempt, 3000) != WAIT_OBJECT_0 ||
            WaitForSingleObject(state.unregistered, 100) != WAIT_TIMEOUT)
            InterlockedExchange(&state.error, 1);
    }
    printf("callback leaving\n");
    SetEvent(state.finished);
}

// Retain an inherited event only as a phase marker. A crash during startup or
// registration is not evidence of the unregistration contract.
static int release_early(void)
{
    WCHAR text[32];
    DWORD length = GetEnvironmentVariableW(L"DXCORE_TEST_MARK", text, ARRAYSIZE(text));
    if (!length || length >= ARRAYSIZE(text))
        return 1;
    HANDLE marker = (HANDLE)(uintptr_t)wcstoull(text, NULL, 10);
    printf("releasing registered adapter without unregister\n");
    if (!SetEvent(marker))
        return 1;
    ULONG refs = IUnknown_Release(state.adapter);
    printf("early release returned refs=%lu\n", refs);
    return 1;
}
static void STDMETHODCALLTYPE early_budget(UINT type, IUnknown *object, void *ctx)
{
    // This mode tests destruction while registered. No application references
    // are acquired or released from the callback itself.
    (void)object;
    (void)ctx;
    printf("early callback type=%u\n", type);
}
static int child(unsigned mode)
{
    typedef HRESULT(WINAPI * Create)(REFIID, void **);
    HMODULE module = LoadLibraryW(L"dxcore.dll");
    Create create = module ? (Create)(void *)GetProcAddress(module, "DXCoreCreateAdapterFactory") : NULL;
    if (!create)
        return UNAVAILABLE;
    HRESULT hr;
    List *list = NULL;
    state.mode = mode;
    state.removed = E_PENDING;
    CALL(create(&factory_iid, (void **)&state.factory));
    Factory *factory = state.factory;
    if (!factory->v->supports(factory, BUDGET))
        return UNAVAILABLE;
    CALL(factory->v->create_list(factory, 1, &graphics, &list_iid, (void **)&list));
    if (!list->v->count(list))
        return UNAVAILABLE;
    CALL(list->v->get(list, 0, &adapter_iid, (void **)&state.adapter));
    DROP(list);
    state.entered = CreateEventW(NULL, TRUE, FALSE, NULL);
    state.attempt = CreateEventW(NULL, TRUE, FALSE, NULL);
    state.finished = CreateEventW(NULL, TRUE, FALSE, NULL);
    state.unregistered = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(state.entered && state.attempt && state.finished && state.unregistered);
    HANDLE worker = NULL;
    if (mode == OTHER)
    {
        worker = CreateThread(NULL, 0, unregister_thread, NULL, 0, NULL);
        CHECK(worker);
    }
    CALL(factory->v->subscribe(factory, state.adapter, BUDGET, mode == EARLY ? early_budget : on_budget,
                               &state, &state.cookie));
    CHECK(state.cookie);
    if (mode == EARLY)
        return release_early();
    DWORD arrived = WaitForSingleObject(state.finished, 5000);
    if (arrived == WAIT_TIMEOUT && !state.calls)
    {
        printf("budget notification unavailable\n");
        return UNAVAILABLE;
    }
    CHECK(arrived == WAIT_OBJECT_0);
    if (worker)
    {
        CHECK(WaitForSingleObject(worker, 5000) == WAIT_OBJECT_0);
        CloseHandle(worker);
    }
    CHECK(state.removed == S_OK && !state.error && state.calls == 1);
    hr = factory->v->unsubscribe(factory, state.cookie);
    printf("duplicate unregister hr=%08lx\n", (ULONG)hr);
    CHECK(hr == E_INVALIDARG);
    Sleep(100);
    CHECK(state.calls == 1);
    DROP(state.adapter);
    DROP(state.factory);
    CloseHandle(state.unregistered);
    CloseHandle(state.finished);
    CloseHandle(state.entered);
    CloseHandle(state.attempt);
    return 0;
done:
    // On failure the isolated process terminates with its callback context
    // still live. Do not cause a second error by dropping a registered adapter.
    return 1;
}
int main(int argc, char **argv)
{
    trace_start();
    if (argc == 2)
        return child((unsigned)atoi(argv[1]));
    DWORD self = run_case(SELF), other = run_case(OTHER);
    SECURITY_ATTRIBUTES inherit = {.nLength = sizeof(inherit), .bInheritHandle = TRUE};
    HANDLE mark = CreateEventW(&inherit, TRUE, FALSE, NULL);
    if (!mark)
        return 1;
    WCHAR text[32];
    swprintf(text, ARRAYSIZE(text), L"%llu", (unsigned long long)(uintptr_t)mark);
    if (!SetEnvironmentVariableW(L"DXCORE_TEST_MARK", text))
        return 1;
    DWORD early = run_case(EARLY);
    BOOL reached = WaitForSingleObject(mark, 0) == WAIT_OBJECT_0;
    CloseHandle(mark);
    printf("self=%08lx other=%08lx release_entered=%d early=%08lx\n", self, other, reached, early);
    if ((self && self != UNAVAILABLE) || (other && other != UNAVAILABLE))
        return 1;
    if (early == UNAVAILABLE && !reached)
        return UNAVAILABLE;
    if (!reached || early == 0 || early == 1)
        return 1;
    // Only a fail-fast termination at the marked boundary supplies this signal.
    // Other exception codes are reported for comparison, never accepted blindly.
    if (early != 0xc0000409u && early != 0xc0000602u)
        return UNAVAILABLE;
    return self || other ? UNAVAILABLE : 0;
}
