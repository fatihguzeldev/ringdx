// Shared scaffolding for standalone guest ABI traces. Each program exits with
// 0 on verified observations, 1 on a mismatch and 77 on an unavailable path.
#pragma once
#define COBJMACROS
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <objbase.h>
#include <stdio.h>
#include <string.h>

#define CALL(expr)                                                                                           \
    do                                                                                                       \
    {                                                                                                        \
        hr = (expr);                                                                                         \
        printf("%s hr=%08lx\n", #expr, (ULONG)hr);                                                           \
        if (FAILED(hr))                                                                                      \
            goto done;                                                                                       \
    } while (0)
#define CHECK(expr)                                                                                          \
    do                                                                                                       \
    {                                                                                                        \
        if (!(expr))                                                                                         \
        {                                                                                                    \
            fprintf(stderr, "failed at %s(%d) %s\n", __FILE__, __LINE__, #expr);                             \
            hr = E_FAIL;                                                                                     \
            goto done;                                                                                       \
        }                                                                                                    \
    } while (0)
#define DROP(object)                                                                                         \
    do                                                                                                       \
    {                                                                                                        \
        if (object)                                                                                          \
        {                                                                                                    \
            IUnknown_Release((IUnknown *)(object));                                                          \
            (object) = NULL;                                                                                 \
        }                                                                                                    \
    } while (0)
#define GUARD 0xaec64c90u
#define UNAVAILABLE 77

static inline void trace_start(void)
{
    setvbuf(stdout, NULL, _IONBF, 0);
    SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX);
    printf("pointer_bytes=%zu\n", sizeof(void *));
}

// Parent remains available to collect the termination result even if native
// validation raises an exception or a callback stalls.
static inline DWORD run_case(unsigned mode)
{
    WCHAR executable[MAX_PATH], cmd[64];
    STARTUPINFOW startup = {.cb = sizeof(startup)};
    PROCESS_INFORMATION pi = {0};
    DWORD len = GetModuleFileNameW(NULL, executable, MAX_PATH), code = 1;
    if (!len || len >= MAX_PATH)
        return 1;
    swprintf(cmd, 64, L"probe %u", mode);
    if (!CreateProcessW(executable, cmd, NULL, NULL, TRUE, 0, NULL, NULL, &startup, &pi))
    {
        printf("case=%u CreateProcess error=%lu\n", mode, GetLastError());
        return 1;
    }
    if (WaitForSingleObject(pi.hProcess, 15000) == WAIT_OBJECT_0)
    {
        if (!GetExitCodeProcess(pi.hProcess, &code))
            code = 1;
    }
    else
    {
        fprintf(stderr, "case=%u timeout or wait failure\n", mode);
        TerminateProcess(pi.hProcess, 1);
        WaitForSingleObject(pi.hProcess, 2000);
    }
    CloseHandle(pi.hThread);
    CloseHandle(pi.hProcess);
    printf("case=%u exit=%08lx\n", mode, code);
    return code;
}
