// Record synchronous native reset messages and the in/out parameter bytes for either caller thread.
struct reset_message {
    UINT id;
    DWORD thread;
};
static struct reset_message reset_messages[256];
static LONG reset_active, reset_message_count;

static LRESULT CALLBACK fixture_window(HWND window, UINT message, WPARAM w, LPARAM l) {
    if (InterlockedCompareExchange(&reset_active, 0, 0)) {
        LONG n = InterlockedIncrement(&reset_message_count) - 1;
        if ((unsigned long)n < COUNT(reset_messages)) {
            reset_messages[n].id = message;
            reset_messages[n].thread = GetCurrentThreadId();
        }
    }
    return DefWindowProcA(window, message, w, l);
}

struct reset_args {
    DEVICE *device;
    DWORD caller;
    HRESULT hr;
    struct {
        BYTE pre[8];
        D3DPRESENT_PARAMETERS value;
        BYTE post[8];
    } guarded;
};

static DWORD WINAPI run_reset(void *argument) {
    struct reset_args *call = argument;
    call->caller = GetCurrentThreadId();
    InterlockedExchange(&reset_active, 1);
#if D3D_VERSION == 90
    call->hr = IDirect3DDevice9Ex_ResetEx((IDirect3DDevice9Ex *)call->device, &call->guarded.value, NULL);
#else
    call->hr = call->device->lpVtbl->Reset(call->device, &call->guarded.value);
#endif
    InterlockedExchange(&reset_active, 0);
    return 0;
}

static HRESULT traced_reset(DEVICE *device, D3DPRESENT_PARAMETERS *params, const char *label, BOOL worker) {
    const DWORD creator = GetCurrentThreadId();
#if D3D_VERSION == 90
    const HWND target_window = params->hDeviceWindow;
#endif
    struct reset_args call = {0};
    call.device = device;
    memset(call.guarded.pre, 0xcd, sizeof(call.guarded.pre));
    memset(call.guarded.post, 0xcd, sizeof(call.guarded.post));
    memcpy(&call.guarded.value, params, sizeof(*params));
    InterlockedExchange(&reset_message_count, 0);
    if (worker) {
        HANDLE thread = CreateThread(NULL, 0, run_reset, &call, 0, NULL);
        if (!thread)
            return HRESULT_FROM_WIN32(GetLastError());
        const DWORD start = GetTickCount();
        for (;;) {
            DWORD wait = MsgWaitForMultipleObjects(1, &thread, FALSE, 100, QS_ALLINPUT);
            if (wait == WAIT_OBJECT_0)
                break;
            if (wait == WAIT_FAILED || GetTickCount() - start > 15000) {
                fprintf(stderr, "wrong-thread Reset did not return\n");
                ExitProcess(2);
            }
            MSG msg;
            while (PeekMessageA(&msg, NULL, 0, 0, PM_REMOVE)) {
                TranslateMessage(&msg);
                DispatchMessageA(&msg);
            }
        }
        CloseHandle(thread);
    } else {
        run_reset(&call);
    }
    printf("%s caller=%s hr=%08lx messages=%ld", label, call.caller == creator ? "creator" : "worker",
           (unsigned long)(DWORD)call.hr, (long)reset_message_count);
    for (LONG i = 0; i < reset_message_count && (unsigned long)i < COUNT(reset_messages); ++i) {
        printf(" %04x/%s", reset_messages[i].id, reset_messages[i].thread == creator ? "creator" : "other");
    }
    printf(" writeback");
    for (size_t i = 0; i < sizeof(*params); ++i) {
        const BYTE before = ((const BYTE *)params)[i];
        const BYTE after = ((const BYTE *)&call.guarded.value)[i];
        if (before != after)
            printf(" %u=%02x->%02x", (unsigned)i, before, after);
    }
    putchar('\n');
    for (size_t i = 0; i < sizeof(call.guarded.pre); ++i) {
        if (call.guarded.pre[i] != 0xcd || call.guarded.post[i] != 0xcd) {
            fprintf(stderr, "reset wrote outside D3DPRESENT_PARAMETERS\n");
            ExitProcess(2);
        }
    }
    memcpy(params, &call.guarded.value, sizeof(*params));
#if D3D_VERSION == 90
    trace_hr("CheckDeviceState after reset",
             IDirect3DDevice9Ex_CheckDeviceState((IDirect3DDevice9Ex *)device, target_window));
#else
    trace_hr("TestCooperativeLevel after reset", device->lpVtbl->TestCooperativeLevel(device));
#endif
    return call.hr;
}
