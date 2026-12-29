#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <objbase.h>

/*
 * Windows 7 does not export CoIncrementMTAUsage from combase.dll.
 * Keep one dedicated thread initialized in the MTA for the process lifetime.
 * This is the compatibility behavior needed by callers that use the process
 * MTA and discard the returned cookie (as windows-core's init_mta does).
 */
static INIT_ONCE g_mta_once = INIT_ONCE_STATIC_INIT;
static HANDLE g_mta_ready = NULL;
static HANDLE g_mta_thread = NULL;
static volatile LONG g_mta_result = E_FAIL;

static DWORD WINAPI mta_worker(void *unused)
{
    (void)unused;
    HRESULT hr = CoInitializeEx(NULL, COINIT_MULTITHREADED);
    InterlockedExchange(&g_mta_result, (LONG)hr);
    SetEvent(g_mta_ready);

    if (SUCCEEDED(hr)) {
        /* Hold the MTA open until process teardown. */
        Sleep(INFINITE);
        CoUninitialize();
    }
    return 0;
}

static BOOL CALLBACK initialize_mta(PINIT_ONCE once, PVOID parameter, PVOID *context)
{
    (void)once;
    (void)parameter;
    (void)context;

    g_mta_ready = CreateEventW(NULL, TRUE, FALSE, NULL);
    if (g_mta_ready == NULL) {
        InterlockedExchange(&g_mta_result, (LONG)HRESULT_FROM_WIN32(GetLastError()));
        return TRUE;
    }

    g_mta_thread = CreateThread(NULL, 0, mta_worker, NULL, 0, NULL);
    if (g_mta_thread == NULL) {
        InterlockedExchange(&g_mta_result, (LONG)HRESULT_FROM_WIN32(GetLastError()));
        SetEvent(g_mta_ready);
        return TRUE;
    }

    /* Do not report success until CoInitializeEx has completed. */
    WaitForSingleObject(g_mta_ready, INFINITE);
    return TRUE;
}

HRESULT WINAPI CoIncrementMTAUsage(void **cookie)
{
    if (cookie == NULL) {
        return E_POINTER;
    }
    *cookie = NULL;

    if (!InitOnceExecuteOnce(&g_mta_once, initialize_mta, NULL, NULL)) {
        return HRESULT_FROM_WIN32(GetLastError());
    }

    HRESULT hr = (HRESULT)InterlockedCompareExchange(&g_mta_result, 0, 0);
    if (FAILED(hr)) {
        return hr;
    }

    /* The calling windows-core code does not retain or decrement this cookie. */
    *cookie = (void *)g_mta_thread;
    return S_OK;
}
