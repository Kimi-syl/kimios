/* KimiOS Windows compatibility layer - shim registry.
 *
 * KIMI_W32_SHIMS(X) is the single source of truth: the table in
 * win32_imports.c is generated from it, so a shim is either registered here or
 * it is not exported to guest images at all.  Entries are grouped by the module
 * whose import table must contain them.
 *
 * Module keys: "kernel32", "msvcrt", "ucrt".  kernelbase.dll is folded into
 * kernel32, api-ms-win-crt-* and ucrtbase.dll into ucrt.
 *
 * A few functions the guest can call are variadic on Windows (printf and
 * friends).  They are assembly stubs, named kimi_stub_*; see win32_printf.c.
 */
#ifndef KIMI_WIN32_SHIMS_H
#define KIMI_WIN32_SHIMS_H
#include "win32_internal.h"
/* ---- data exports (win32_compat_data.c) ----
 *
 * A PE import table can name a VARIABLE, not just a function: msvcrt exports
 * __argv, _environ and _timezone and the guest's code links against the
 * address directly.  These cannot live in the function table below (the IAT
 * slot must receive the address of the variable, not of a stub), so they have
 * their own macro and win32_imports.c checks it before reporting a symbol
 * missing. */
extern char **kimi_data___argv;
extern char **kimi_data__environ;
extern int32_t kimi_data__timezone;
#define KIMI_W32_DATA(D)                 \
    D(msvcrt, __argv, kimi_data___argv)  \
    D(msvcrt, _environ, kimi_data__environ) \
    D(msvcrt, _timezone, kimi_data__timezone) \
    D(ucrt, __timezone, kimi_data__timezone) \
    D(ucrt, __daylight, kimi_data__daylight) \
    D(ucrt, __tzname, kimi_data__tzname)
/* _timezone/__daylight/__tzname are plain variables in ucrt, and tools import
 * them as DATA: the IAT slot must point at the variable, not at a function. */
extern int32_t kimi_data__timezone;
extern int32_t kimi_data__daylight;
extern char **kimi_data__tzname;
void *kimi_w32_data_find(const char *module, const char *name);
void kimi_compat_data_init(kimi_w32_ctx *c);
/* Rebuild the guest `_environ` array after the environment changes. */
void kimi_env_refresh(kimi_w32_ctx *c);
#define KIMI_W32_SHIMS(X)                            \
    /* ---- kernel32: console / process ---- */      \
    X(kernel32, GetStdHandle, shim_GetStdHandle)     \
    X(kernel32, WriteFile, shim_WriteFile)           \
    X(kernel32, WriteConsoleA, shim_WriteConsoleA)   \
    X(kernel32, WriteConsoleW, shim_WriteConsoleW)   \
    X(kernel32, ReadFile, shim_ReadFile)             \
    X(kernel32, ReadConsoleA, shim_ReadConsoleA)     \
    X(kernel32, ExitProcess, shim_ExitProcess)       \
    X(kernel32, GetLastError, shim_GetLastError)     \
    X(kernel32, SetLastError, shim_SetLastError)     \
    X(kernel32, GetCurrentProcessId, shim_GetCurrentProcessId) \
    X(kernel32, GetCurrentThreadId, shim_GetCurrentThreadId)   \
    X(kernel32, GetCurrentProcess, shim_GetCurrentProcess)     \
    X(kernel32, GetCurrentThread, shim_GetCurrentThread)       \
    X(kernel32, TerminateProcess, shim_TerminateProcess)       \
    X(kernel32, SetConsoleCtrlHandler, shim_SetConsoleCtrlHandler) \
    X(kernel32, FlushFileBuffers, shim_FlushFileBuffers)       \
    X(kernel32, OutputDebugStringA, shim_OutputDebugStringA)   \
    X(kernel32, GetCommandLineA, shim_GetCommandLineA)         \
    X(kernel32, GetCommandLineW, shim_GetCommandLineW)         \
    X(kernel32, GetStartupInfoA, shim_GetStartupInfoA)         \
    X(kernel32, GetStartupInfoW, shim_GetStartupInfoW)         \
    X(kernel32, IsDebuggerPresent, shim_IsDebuggerPresent)     \
    /* ---- kernel32: files ---- */                            \
    X(kernel32, CloseHandle, shim_CloseHandle)                 \
    X(kernel32, CreateFileA, shim_CreateFileA)                 \
    X(kernel32, CreateFileW, shim_CreateFileW)                 \
    X(kernel32, SetFilePointer, shim_SetFilePointer)           \
    X(kernel32, SetFilePointerEx, shim_SetFilePointerEx)       \
    X(kernel32, GetFileSize, shim_GetFileSize)                 \
    X(kernel32, GetFileSizeEx, shim_GetFileSizeEx)             \
    X(kernel32, GetFileType, shim_GetFileType)                 \
    X(kernel32, SetEndOfFile, shim_SetEndOfFile)               \
    X(kernel32, DeleteFileA, shim_DeleteFileA)                 \
    X(kernel32, DeleteFileW, shim_DeleteFileW)                 \
    X(kernel32, MoveFileA, shim_MoveFileA)                     \
    X(kernel32, CopyFileA, shim_CopyFileA)                     \
    X(kernel32, CreateDirectoryA, shim_CreateDirectoryA)       \
    X(kernel32, RemoveDirectoryA, shim_RemoveDirectoryA)       \
    X(kernel32, GetCurrentDirectoryA, shim_GetCurrentDirectoryA) \
    X(kernel32, SetCurrentDirectoryA, shim_SetCurrentDirectoryA) \
    X(kernel32, GetFileAttributesA, shim_GetFileAttributesA)   \
    X(kernel32, GetFullPathNameA, shim_GetFullPathNameA)       \
    X(kernel32, GetFullPathNameW, shim_GetFullPathNameW)       \
    X(kernel32, SetStdHandle, shim_SetStdHandle)               \
    X(kernel32, GetConsoleScreenBufferInfo, shim_GetConsoleScreenBufferInfo) \
    X(kernel32, SearchPathW, shim_SearchPathW)                 \
    X(kernel32, FindFirstFileW, shim_FindFirstFileW)           \
    X(kernel32, FindNextFileW, shim_FindNextFileW)             \
    X(kernel32, FindClose, shim_FindClose)                     \
    X(kernel32, GetFileTime, shim_GetFileTime)                 \
    X(kernel32, VirtualProtect, shim_VirtualProtect)           \
    X(kernel32, VirtualQuery, shim_VirtualQuery)               \
    X(kernel32, IsDBCSLeadByteEx, shim_IsDBCSLeadByteEx)       \
    X(kernel32, lstrlenA, shim_lstrlenA)                       \
    X(kernel32, lstrlenW, shim_lstrlenW)                       \
    X(kernel32, lstrcpyA, shim_lstrcpyA)                       \
    X(kernel32, lstrcmpA, shim_lstrcmpA)                       \
    X(kernel32, lstrcmpiA, shim_lstrcmpiA)                     \
    X(kernel32, GetConsoleMode, shim_GetConsoleMode)           \
    X(kernel32, SetConsoleMode, shim_SetConsoleMode)           \
    X(kernel32, GetConsoleOutputCP, shim_GetConsoleOutputCP)   \
    X(kernel32, SetConsoleOutputCP, shim_SetConsoleOutputCP)   \
    /* ---- kernel32: modules / memory ---- */                 \
    X(kernel32, GetModuleHandleA, shim_GetModuleHandleA)       \
    X(kernel32, GetModuleHandleW, shim_GetModuleHandleW)       \
    X(kernel32, GetModuleFileNameA, shim_GetModuleFileNameA)   \
    X(kernel32, GetProcAddress, shim_GetProcAddress)           \
    X(kernel32, LoadLibraryA, shim_LoadLibraryA)               \
    X(kernel32, FreeLibrary, shim_FreeLibrary)                 \
    X(kernel32, VirtualAlloc, shim_VirtualAlloc)               \
    X(kernel32, VirtualFree, shim_VirtualFree)                 \
    X(kernel32, HeapCreate, shim_HeapCreate)                   \
    X(kernel32, HeapDestroy, shim_HeapDestroy)                 \
    X(kernel32, HeapAlloc, shim_HeapAlloc)                     \
    X(kernel32, HeapFree, shim_HeapFree)                       \
    X(kernel32, HeapReAlloc, shim_HeapReAlloc)                 \
    X(kernel32, HeapSize, shim_HeapSize)                       \
    X(kernel32, GetProcessHeap, shim_GetProcessHeap)           \
    /* ---- kernel32: time ---- */                             \
    X(kernel32, GetSystemTimeAsFileTime, shim_GetSystemTimeAsFileTime) \
    X(kernel32, GetSystemTime, shim_GetSystemTime)             \
    X(kernel32, GetLocalTime, shim_GetLocalTime)               \
    X(kernel32, GetTickCount, shim_GetTickCount)               \
    X(kernel32, GetTickCount64, shim_GetTickCount64)           \
    X(kernel32, QueryPerformanceCounter, shim_QueryPerformanceCounter) \
    X(kernel32, QueryPerformanceFrequency, shim_QueryPerformanceFrequency) \
    X(kernel32, Sleep, shim_Sleep)                             \
    /* ---- kernel32: environment / system info ---- */        \
    X(kernel32, GetEnvironmentVariableA, shim_GetEnvironmentVariableA) \
    X(kernel32, GetEnvironmentStrings, shim_GetEnvironmentStrings)     \
    X(kernel32, GetEnvironmentStringsA, shim_GetEnvironmentStrings)    \
    X(kernel32, GetEnvironmentStringsW, shim_GetEnvironmentStringsW)   \
    X(kernel32, FreeEnvironmentStringsA, shim_FreeEnvironmentStringsA) \
    X(kernel32, FreeEnvironmentStringsW, shim_FreeEnvironmentStringsW) \
    X(kernel32, GetACP, shim_GetACP)                           \
    X(kernel32, GetOEMCP, shim_GetOEMCP)                       \
    X(kernel32, GetCPInfo, shim_GetCPInfo)                     \
    X(kernel32, IsProcessorFeaturePresent, shim_IsProcessorFeaturePresent) \
    X(kernel32, GetSystemInfo, shim_GetSystemInfo)             \
    X(kernel32, GetVersionExA, shim_GetVersionExA)             \
    X(kernel32, GetVersion, shim_GetVersion)                   \
    X(kernel32, MultiByteToWideChar, shim_MultiByteToWideChar) \
    X(kernel32, WideCharToMultiByte, shim_WideCharToMultiByte) \
    /* ---- kernel32: synchronisation (single threaded guest) ---- */ \
    X(kernel32, InitializeCriticalSection, shim_InitializeCriticalSection) \
    X(kernel32, InitializeCriticalSectionAndSpinCount, shim_InitializeCriticalSectionAndSpinCount) \
    X(kernel32, EnterCriticalSection, shim_EnterCriticalSection) \
    X(kernel32, LeaveCriticalSection, shim_LeaveCriticalSection) \
    X(kernel32, DeleteCriticalSection, shim_DeleteCriticalSection) \
    X(kernel32, TryEnterCriticalSection, shim_TryEnterCriticalSection) \
    X(kernel32, InterlockedIncrement, shim_InterlockedIncrement) \
    X(kernel32, InterlockedDecrement, shim_InterlockedDecrement) \
    X(kernel32, InterlockedExchange, shim_InterlockedExchange)   \
    X(kernel32, InterlockedExchangeAdd, shim_InterlockedExchangeAdd) \
    X(kernel32, InterlockedCompareExchange, shim_InterlockedCompareExchange) \
    X(kernel32, EncodePointer, shim_EncodePointer)             \
    X(kernel32, DecodePointer, shim_DecodePointer)             \
    X(kernel32, TlsAlloc, shim_TlsAlloc)                       \
    X(kernel32, TlsFree, shim_TlsFree)                         \
    X(kernel32, TlsGetValue, shim_TlsGetValue)                 \
    X(kernel32, TlsSetValue, shim_TlsSetValue)                 \
    X(kernel32, SetUnhandledExceptionFilter, shim_SetUnhandledExceptionFilter) \
    X(kernel32, UnhandledExceptionFilter, shim_UnhandledExceptionFilter) \
    X(kernel32, RaiseException, shim_RaiseException)           \
    /* ---- kernel32: waits, threads, locks ---- */            \
    X(kernel32, WaitForSingleObject, shim_WaitForSingleObject) \
    X(kernel32, WaitForSingleObjectEx, shim_WaitForSingleObjectEx) \
    X(kernel32, WaitForMultipleObjects, shim_WaitForMultipleObjects) \
    X(kernel32, SleepEx, shim_SleepEx)                         \
    X(kernel32, CreateEventA, shim_CreateEventA)               \
    X(kernel32, CreateEventW, shim_CreateEventW)               \
    X(kernel32, SetEvent, shim_SetEvent)                       \
    X(kernel32, ResetEvent, shim_ResetEvent)                   \
    X(kernel32, InitializeCriticalSectionEx, shim_InitializeCriticalSectionEx) \
    X(kernel32, InitializeSRWLock, shim_InitializeSRWLock)     \
    X(kernel32, AcquireSRWLockExclusive, shim_AcquireSRWLockExclusive) \
    X(kernel32, ReleaseSRWLockExclusive, shim_ReleaseSRWLockExclusive) \
    X(kernel32, TryAcquireSRWLockExclusive, shim_TryAcquireSRWLockExclusive) \
    X(kernel32, AcquireSRWLockShared, shim_AcquireSRWLockShared) \
    X(kernel32, ReleaseSRWLockShared, shim_ReleaseSRWLockShared) \
    X(kernel32, TryAcquireSRWLockShared, shim_TryAcquireSRWLockShared) \
    X(kernel32, InitializeConditionVariable, shim_InitializeConditionVariable) \
    X(kernel32, SleepConditionVariableCS, shim_SleepConditionVariableCS) \
    X(kernel32, SleepConditionVariableSRW, shim_SleepConditionVariableSRW) \
    X(kernel32, WakeConditionVariable, shim_WakeConditionVariable) \
    X(kernel32, WakeAllConditionVariable, shim_WakeAllConditionVariable) \
    X(kernel32, CreateThread, shim_CreateThread)               \
    X(kernel32, ExitThread, shim_ExitThread)                   \
    X(kernel32, GetExitCodeThread, shim_GetExitCodeThread)     \
    X(kernel32, DuplicateHandle, shim_DuplicateHandle)         \
    /* ---- kernel32: toolhelp / local heap / messages ---- */ \
    X(kernel32, CreateToolhelp32Snapshot, shim_CreateToolhelp32Snapshot) \
    X(kernel32, Module32FirstW, shim_Module32FirstW)           \
    X(kernel32, Module32NextW, shim_Module32NextW)             \
    X(kernel32, Process32FirstW, shim_Process32FirstW)         \
    X(kernel32, Process32NextW, shim_Process32NextW)           \
    X(kernel32, LocalAlloc, shim_LocalAlloc)                   \
    X(kernel32, LocalFree, shim_LocalFree)                     \
    X(kernel32, LocalReAlloc, shim_LocalReAlloc)               \
    X(kernel32, LocalSize, shim_LocalSize)                     \
    X(kernel32, LocalCompact, shim_LocalCompact)               \
    X(kernel32, FormatMessageA, shim_FormatMessageA)           \
    /* ---- kernel32: files / time ---- */                     \
    X(kernel32, SetFileTime, shim_SetFileTime)                 \
    X(kernel32, SystemTimeToFileTime, shim_SystemTimeToFileTime) \
    X(kernel32, MoveFileExW, shim_MoveFileExW)                 \
    /* ---- kernel32: modules ---- */                          \
    X(kernel32, LoadLibraryExA, shim_LoadLibraryExA)           \
    X(kernel32, LoadLibraryExW, shim_LoadLibraryExW)           \
    X(kernel32, LoadLibraryW, shim_LoadLibraryW)               \
    X(kernel32, GetModuleHandleExA, shim_GetModuleHandleExA)   \
    X(kernel32, GetModuleHandleExW, shim_GetModuleHandleExW)   \
    X(kernel32, PeekNamedPipe, shim_PeekNamedPipe)             \
    /* ---- kernel32: idn / version / unwind ---- */           \
    X(kernel32, IdnToAscii, shim_IdnToAscii)                   \
    X(kernel32, IdnToUnicode, shim_IdnToUnicode)               \
    X(kernel32, VerSetConditionMask, shim_VerSetConditionMask) \
    X(kernel32, VerifyVersionInfoW, shim_VerifyVersionInfoW)   \
    X(kernel32, InitializeSListHead, shim_InitializeSListHead) \
    X(kernel32, RtlCaptureContext, shim_RtlCaptureContext)     \
    X(kernel32, RtlLookupFunctionEntry, shim_RtlLookupFunctionEntry) \
    X(kernel32, RtlVirtualUnwind, shim_RtlVirtualUnwind)       \
    X(kernel32, RtlUnwindEx, shim_RtlUnwindEx)                 \
    /* ---- msvcrt: stdio ---- */                              \
    X(msvcrt, printf, kimi_stub_printf)                        \
    X(msvcrt, fprintf, kimi_stub_fprintf)                      \
    X(msvcrt, sprintf, kimi_stub_sprintf)                      \
    X(msvcrt, snprintf, kimi_stub_snprintf)                    \
    X(msvcrt, _snprintf, kimi_stub__snprintf)                  \
    X(msvcrt, vprintf, shim_vprintf)                           \
    X(msvcrt, vfprintf, shim_vfprintf)                         \
    X(msvcrt, vsprintf, shim_vsprintf)                         \
    X(msvcrt, vsnprintf, shim_vsnprintf)                       \
    X(msvcrt, _vsnprintf, shim__vsnprintf)                     \
    X(msvcrt, __stdio_common_vfprintf, shim___stdio_common_vfprintf) \
    X(msvcrt, __stdio_common_vsprintf, shim___stdio_common_vsprintf) \
    X(msvcrt, __acrt_iob_func, shim___acrt_iob_func)           \
    X(msvcrt, __iob_func, shim___iob_func)                     \
    X(msvcrt, puts, shim_puts)                                 \
    X(msvcrt, fputs, shim_fputs)                               \
    X(msvcrt, fputc, shim_fputc)                               \
    X(msvcrt, putc, shim_fputc)                                \
    X(msvcrt, putchar, shim_putchar)                           \
    X(msvcrt, fgetc, shim_fgetc)                               \
    X(msvcrt, getc, shim_fgetc)                                \
    X(msvcrt, getchar, shim_getchar)                           \
    X(msvcrt, ungetc, shim_ungetc)                             \
    X(msvcrt, fwrite, shim_fwrite)                             \
    X(msvcrt, fread, shim_fread)                               \
    X(msvcrt, fflush, shim_fflush)                             \
    X(msvcrt, fopen, shim_fopen)                               \
    X(msvcrt, fclose, shim_fclose)                             \
    X(msvcrt, fseek, shim_fseek)                               \
    X(msvcrt, ftell, shim_ftell)                               \
    X(msvcrt, _fseeki64, shim__fseeki64)                       \
    X(msvcrt, _ftelli64, shim__ftelli64)                       \
    X(msvcrt, rewind, shim_rewind)                             \
    X(msvcrt, feof, shim_feof)                                 \
    X(msvcrt, ferror, shim_ferror)                             \
    X(msvcrt, clearerr, shim_clearerr)                         \
    X(msvcrt, setvbuf, shim_setvbuf)                           \
    X(msvcrt, setbuf, shim_setbuf)                             \
    X(msvcrt, _fileno, shim__fileno)                           \
    X(msvcrt, fileno, shim__fileno)                            \
    X(msvcrt, _setmode, shim__setmode)                         \
    X(msvcrt, _isatty, shim__isatty)                           \
    X(msvcrt, _get_osfhandle, shim__get_osfhandle)             \
    X(msvcrt, _commit, shim__commit)                           \
    X(msvcrt, remove, shim_remove)                             \
    X(msvcrt, rename, shim_rename)                             \
    X(msvcrt, tmpnam, shim_tmpnam)                             \
    X(msvcrt, perror, shim_perror)                             \
    /* ---- msvcrt: CRT startup ---- */                        \
    X(msvcrt, __getmainargs, shim___getmainargs)               \
    X(msvcrt, __wgetmainargs, shim___wgetmainargs)             \
    X(msvcrt, _initterm, shim__initterm)                       \
    X(msvcrt, _initterm_e, shim__initterm_e)                   \
    X(msvcrt, _cexit, shim__cexit)                             \
    X(msvcrt, _exit, shim__exit)                               \
    X(msvcrt, exit, shim_exit)                                 \
    X(msvcrt, _onexit, shim__onexit)                           \
    X(msvcrt, atexit, shim_atexit)                             \
    X(msvcrt, abort, shim_abort)                               \
    X(msvcrt, __set_app_type, shim___set_app_type)             \
    X(msvcrt, _set_app_type, shim__set_app_type)               \
    X(msvcrt, __setusermatherr, shim___setusermatherr)         \
    X(msvcrt, _configthreadlocale, shim__configthreadlocale)   \
    X(msvcrt, _set_fmode, shim__set_fmode)                     \
    X(msvcrt, _get_fmode, shim__get_fmode)                     \
    X(msvcrt, __p__fmode, shim___p__fmode)                     \
    X(msvcrt, __p__commode, shim___p__commode)                 \
    X(msvcrt, _amsg_exit, shim__amsg_exit)                     \
    X(msvcrt, _controlfp, shim__controlfp)                     \
    X(msvcrt, _controlfp_s, shim__controlfp_s)                 \
    X(msvcrt, __control87_2, shim___control87_2)               \
    X(msvcrt, _errno, shim__errno)                             \
    X(msvcrt, __p___argc, shim___p___argc)                     \
    X(msvcrt, __p___argv, shim___p___argv)                     \
    X(msvcrt, __p___wargv, shim___p___wargv)                   \
    X(msvcrt, _get_initial_narrow_environment, shim__get_initial_narrow_environment) \
    X(msvcrt, _get_initial_wide_environment, shim__get_initial_wide_environment) \
    /* ---- msvcrt: heap / misc ---- */                        \
    X(msvcrt, malloc, shim_malloc)                             \
    X(msvcrt, calloc, shim_calloc)                             \
    X(msvcrt, realloc, shim_realloc)                           \
    X(msvcrt, free, shim_free)                                 \
    X(msvcrt, _aligned_malloc, shim__aligned_malloc)           \
    X(msvcrt, _aligned_free, shim__aligned_free)               \
    X(msvcrt, getenv, shim_getenv)                             \
    X(msvcrt, _putenv, shim__putenv)                           \
    X(msvcrt, _strdup, shim__strdup)                           \
    X(msvcrt, strdup, shim__strdup)                            \
    X(msvcrt, time, shim_time)                                 \
    X(msvcrt, _time64, shim__time64)                           \
    X(msvcrt, clock, shim_clock)                               \
    X(msvcrt, _getpid, shim__getpid)                           \
    X(msvcrt, _sleep, shim__sleep)                             \
    X(msvcrt, _beginthreadex, shim__beginthreadex)             \
    X(msvcrt, _endthreadex, shim__endthreadex)                 \
    X(msvcrt, _beginthread, shim__beginthread)                 \
    X(msvcrt, _endthread, shim__endthread)                     \
    /* ---- msvcrt: locale / locks / data symbols ---- */      \
    X(msvcrt, localeconv, shim_localeconv)                     \
    X(msvcrt, ___lc_codepage_func, shim____lc_codepage_func)   \
    X(msvcrt, ___mb_cur_max_func, shim____mb_cur_max_func)     \
    X(msvcrt, _lock, shim__lock)                               \
    X(msvcrt, _unlock, shim__unlock)                           \
    X(msvcrt, signal, shim_signal)                             \
    X(msvcrt, raise, shim_raise)                               \
    X(msvcrt, __C_specific_handler, shim___C_specific_handler) \
    X(msvcrt, __CxxFrameHandler3, shim___CxxFrameHandler3)     \
    X(msvcrt, _fmode, &kimi_w32_fmode)                         \
    X(msvcrt, _commode, &kimi_w32_commode)                     \
    X(msvcrt, __initenv, &kimi_w32_initenv)                    \
    /* ---- msvcrt: byte/string helpers ---- */                \
    X(msvcrt, memcpy, shim_memcpy)                             \
    X(msvcrt, memmove, shim_memmove)                           \
    X(msvcrt, memset, shim_memset)                             \
    X(msvcrt, memcmp, shim_memcmp)                             \
    X(msvcrt, strlen, shim_strlen)                             \
    X(msvcrt, wcslen, shim_wcslen)                             \
    X(msvcrt, strcmp, shim_strcmp)                             \
    X(msvcrt, strncmp, shim_strncmp)                           \
    X(msvcrt, strcpy, shim_strcpy)                             \
    X(msvcrt, strncpy, shim_strncpy)                           \
    X(msvcrt, strcat, shim_strcat)                             \
    X(msvcrt, strchr, shim_strchr)                             \
    X(msvcrt, strrchr, shim_strrchr)                           \
    X(msvcrt, strstr, shim_strstr)                             \
    X(msvcrt, strerror, shim_strerror)                         \
    X(msvcrt, atoi, shim_atoi)                                 \
    X(msvcrt, atol, shim_atol)                                 \
    X(msvcrt, _atoi64, shim__atoi64)                           \
    X(msvcrt, atof, shim_atof)                                 \
    X(msvcrt, toupper, shim_toupper)                           \
    X(msvcrt, tolower, shim_tolower)                           \
    /* ---- ucrt (api-ms-win-crt-* / ucrtbase.dll) ---- */     \
    X(ucrt, __stdio_common_vfprintf, shim___stdio_common_vfprintf) \
    X(ucrt, __stdio_common_vsprintf, shim___stdio_common_vsprintf) \
    X(ucrt, __acrt_iob_func, shim___acrt_iob_func)             \
    X(ucrt, __getmainargs, shim___getmainargs)                 \
    X(ucrt, _initterm, shim__initterm)                         \
    X(ucrt, _initterm_e, shim__initterm_e)                     \
    X(ucrt, _configure_narrow_argv, shim__configure_narrow_argv) \
    X(ucrt, _initialize_narrow_environment, shim__initialize_narrow_environment) \
    X(ucrt, _set_app_type, shim__set_app_type)                 \
    X(ucrt, _set_fmode, shim__set_fmode)                       \
    X(ucrt, __p__fmode, shim___p__fmode)                       \
    X(ucrt, _errno, shim__errno)                               \
    X(ucrt, _cexit, shim__cexit)                               \
    X(ucrt, exit, shim_exit)                                   \
    X(ucrt, _exit, shim__exit)                                 \
    X(ucrt, abort, shim_abort)                                 \
    X(ucrt, _register_onexit_function, shim__register_onexit_function) \
    X(ucrt, _crt_atexit, shim__crt_atexit)                     \
    X(ucrt, _crt_at_quick_exit, shim__crt_at_quick_exit)       \
    X(ucrt, fwrite, shim_fwrite)                               \
    X(ucrt, fputs, shim_fputs)                                 \
    X(ucrt, fputc, shim_fputc)                                 \
    X(ucrt, fflush, shim_fflush)                               \
    X(ucrt, fclose, shim_fclose)                               \
    X(ucrt, fopen, shim_fopen)                                 \
    X(ucrt, fread, shim_fread)                                 \
    X(ucrt, fseek, shim_fseek)                                 \
    X(ucrt, ftell, shim_ftell)                                 \
    X(ucrt, fgetc, shim_fgetc)                                 \
    X(ucrt, ungetc, shim_ungetc)                               \
    X(ucrt, feof, shim_feof)                                   \
    X(ucrt, ferror, shim_ferror)                               \
    X(ucrt, clearerr, shim_clearerr)                           \
    X(ucrt, _fileno, shim__fileno)                             \
    X(ucrt, _setmode, shim__setmode)                           \
    X(ucrt, _isatty, shim__isatty)                             \
    X(ucrt, malloc, shim_malloc)                               \
    X(ucrt, calloc, shim_calloc)                               \
    X(ucrt, realloc, shim_realloc)                             \
    X(ucrt, free, shim_free)                                   \
    X(ucrt, getenv, shim_getenv)                               \
    X(ucrt, time, shim_time)                                   \
    X(ucrt, clock, shim_clock)                                 \
    X(ucrt, _getpid, shim__getpid)                             \
    X(ucrt, _beginthreadex, shim__beginthreadex)               \
    /* ---- ucrt: _s strings + invalid parameters ---- */      \
    X(ucrt, strspn, shim_strspn)                               \
    X(ucrt, strcspn, shim_strcspn)                             \
    X(ucrt, strpbrk, shim_strpbrk)                             \
    X(ucrt, _stricmp, shim__stricmp)                           \
    X(ucrt, wcsncmp, shim_wcsncmp)                             \
    X(ucrt, wcscmp, shim_wcscmp)                               \
    X(ucrt, wcsncpy_s, shim_wcsncpy_s)                         \
    X(ucrt, wcscpy_s, shim_wcscpy_s)                           \
    X(ucrt, strcpy_s, shim_strcpy_s)                           \
    X(ucrt, strncpy_s, shim_strncpy_s)                         \
    X(ucrt, strerror_s, shim_strerror_s)                       \
    X(msvcrt, strspn, shim_strspn)                             \
    X(msvcrt, strcspn, shim_strcspn)                           \
    X(msvcrt, strpbrk, shim_strpbrk)                           \
    X(msvcrt, _stricmp, shim__stricmp)                         \
    X(msvcrt, wcsncmp, shim_wcsncmp)                           \
    X(msvcrt, wcscmp, shim_wcscmp)                             \
    X(msvcrt, wcsncpy_s, shim_wcsncpy_s)                       \
    X(msvcrt, wcscpy_s, shim_wcscpy_s)                         \
    X(msvcrt, strcpy_s, shim_strcpy_s)                         \
    X(msvcrt, strncpy_s, shim_strncpy_s)                       \
    X(msvcrt, strerror_s, shim_strerror_s)                     \
    X(msvcrt, _set_invalid_parameter_handler, shim__set_invalid_parameter_handler) \
    X(msvcrt, _get_invalid_parameter_handler, shim__get_invalid_parameter_handler) \
    X(ucrt, _set_invalid_parameter_handler, shim__set_invalid_parameter_handler) \
    X(ucrt, _get_invalid_parameter_handler, shim__get_invalid_parameter_handler) \
    /* ---- ucrt: startup tables / exit ---- */                \
    X(ucrt, _initialize_onexit_table, shim__initialize_onexit_table) \
    X(ucrt, _execute_onexit_table, shim__execute_onexit_table) \
    X(ucrt, _register_thread_local_exe_atexit_callback, shim__register_thread_local_exe_atexit_callback) \
    X(ucrt, _seh_filter_exe, shim__seh_filter_exe)             \
    X(ucrt, terminate, shim_terminate)                         \
    X(ucrt, _c_exit, shim__c_exit)                             \
    X(ucrt, _set_new_mode, shim__set_new_mode)                 \
    X(ucrt, _configure_wide_argv, shim__configure_wide_argv)   \
    X(ucrt, _initialize_wide_environment, shim__initialize_wide_environment) \
    X(ucrt, _get_initial_wide_environment, shim__get_initial_wide_environment) \
    /* ---- ucrt: file descriptors / streams ---- */           \
    X(ucrt, _read, shim__read)                                 \
    X(ucrt, _write, shim__write)                               \
    X(ucrt, _close, shim__close)                               \
    X(ucrt, _lseeki64, shim__lseeki64)                         \
    X(ucrt, _fstat64, shim__fstat64)                           \
    X(ucrt, _wstat64, shim__wstat64)                           \
    X(ucrt, _unlink, shim__unlink)                             \
    X(ucrt, _mkdir, shim__mkdir)                               \
    X(ucrt, _fullpath, shim__fullpath)                         \
    X(ucrt, fgets, shim_fgets)                                 \
    X(ucrt, getc, shim_getc)                                   \
    X(ucrt, _getch, shim__getch)                               \
    X(ucrt, _fdopen, shim__fdopen)                             \
    X(ucrt, _wsopen_s, shim__wsopen_s)                         \
    X(ucrt, _wfsopen, shim__wfsopen)                           \
    X(ucrt, _wfreopen_s, shim__wfreopen_s)                     \
    /* ---- ucrt: time / locale / sort ---- */                 \
    X(ucrt, _localtime64_s, shim__localtime64_s)               \
    X(ucrt, _gmtime64_s, shim__gmtime64_s)                     \
    X(ucrt, strftime, shim_strftime)                           \
    X(ucrt, setlocale, shim_setlocale)                         \
    X(ucrt, qsort, shim_qsort)                                 \
    X(ucrt, bsearch, shim_bsearch)                             \
    X(ucrt, _fseeki64, shim__fseeki64)                         \
    X(ucrt, _get_osfhandle, shim__get_osfhandle)               \
    X(ucrt, _configthreadlocale, shim__configthreadlocale)     \
    X(ucrt, __setusermatherr, shim___setusermatherr)           \
    X(ucrt, __p___argc, shim___p___argc)                       \
    X(ucrt, __p___wargv, shim___p___wargv)                     \
    X(ucrt, __p__commode, shim___p__commode)                   \
    X(ucrt, _time64, shim__time64)                             \
    X(ucrt, _strdup, shim__strdup)                             \
    X(ucrt, strcmp, shim_strcmp)                               \
    X(ucrt, strncmp, shim_strncmp)                             \
    X(ucrt, puts, shim_puts)                                   \
    /* ---- bcrypt: real CSPRNG ---- */                         \
    X(bcrypt, BCryptGenRandom, shim_BCryptGenRandom)           \
    /* ---- CRT: wide strings, classification, numbers (win32_crt_string.c) ---- */ \
    X(msvcrt, wcschr, shim_wcschr)                             \
    X(msvcrt, wcsrchr, shim_wcsrchr)                           \
    X(msvcrt, wcspbrk, shim_wcspbrk)                           \
    X(msvcrt, wcsstr, shim_wcsstr)                             \
    X(msvcrt, wcstok, shim_wcstok)                             \
    X(msvcrt, wcsspn, shim_wcsspn)                             \
    X(msvcrt, wcscspn, shim_wcscspn)                           \
    X(msvcrt, _wcsicmp, shim__wcsicmp)                         \
    X(msvcrt, _wcsnicmp, shim__wcsnicmp)                       \
    X(msvcrt, wcscoll, shim_wcscoll)                           \
    X(msvcrt, _wcsicoll, shim__wcsicoll)                       \
    X(msvcrt, _wcsncoll, shim__wcsncoll)                       \
    X(msvcrt, _wcsnicoll, shim__wcsnicoll)                     \
    X(msvcrt, _wcslwr, shim__wcslwr)                           \
    X(msvcrt, _wcsupr, shim__wcsupr)                           \
    X(msvcrt, wcsnlen, shim_wcsnlen)                           \
    X(msvcrt, _memicmp, shim__memicmp)                         \
    X(msvcrt, _strnicmp, shim__strnicmp)                       \
    X(msvcrt, strcoll, shim_strcoll)                           \
    X(msvcrt, _strcoll, shim__strcoll)                         \
    X(msvcrt, _strncoll, shim__strncoll)                       \
    X(msvcrt, _stricoll, shim_stricoll)                        \
    X(msvcrt, _strnicoll, shim__strnicoll)                     \
    X(msvcrt, _strlwr, shim__strlwr)                           \
    X(msvcrt, _strupr, shim__strupr)                           \
    X(msvcrt, strncat, shim_strncat)                           \
    X(msvcrt, strnlen, shim_strnlen)                           \
    X(msvcrt, isalnum, shim_isalnum)                           \
    X(msvcrt, isalpha, shim_isalpha)                           \
    X(msvcrt, isblank, shim_isblank)                           \
    X(msvcrt, iscntrl, shim_iscntrl)                           \
    X(msvcrt, isdigit, shim_isdigit)                           \
    X(msvcrt, isgraph, shim_isgraph)                           \
    X(msvcrt, islower, shim_islower)                           \
    X(msvcrt, isprint, shim_isprint)                           \
    X(msvcrt, ispunct, shim_ispunct)                           \
    X(msvcrt, isspace, shim_isspace)                           \
    X(msvcrt, isupper, shim_isupper)                           \
    X(msvcrt, isxdigit, shim_isxdigit)                         \
    X(msvcrt, iswalnum, shim_iswalnum)                         \
    X(msvcrt, iswalpha, shim_iswalpha)                         \
    X(msvcrt, iswdigit, shim_iswdigit)                         \
    X(msvcrt, iswlower, shim_iswlower)                         \
    X(msvcrt, iswprint, shim_iswprint)                         \
    X(msvcrt, iswpunct, shim_iswpunct)                         \
    X(msvcrt, iswspace, shim_iswspace)                         \
    X(msvcrt, iswupper, shim_iswupper)                         \
    X(msvcrt, iswxdigit, shim_iswxdigit)                       \
    X(msvcrt, towupper, shim_towupper)                         \
    X(msvcrt, towlower, shim_towlower)                         \
    X(msvcrt, wcstol, shim_wcstol)                             \
    X(msvcrt, wcstoul, shim_wcstoul)                           \
    X(msvcrt, _wcstoi64, shim__wcstoi64)                       \
    X(msvcrt, _wcstoui64, shim__wcstoui64)                     \
    X(msvcrt, wcstod, shim_wcstod)                             \
    X(msvcrt, wtoi, shim_wtoi)                                 \
    X(msvcrt, wtol, shim_wtol)                                 \
    X(msvcrt, _wtoi64, shim__wtoi64)                           \
    X(msvcrt, strtol, shim_strtol)                             \
    X(msvcrt, strtoul, shim_strtoul)                           \
    X(msvcrt, strtod, shim_strtod)                             \
    X(msvcrt, _splitpath_s, shim__splitpath_s)                 \
    X(msvcrt, _splitpath, shim__splitpath)                     \
    X(msvcrt, _itoa_s, shim__itoa_s)                           \
    X(msvcrt, _itoa, shim__itoa)                               \
    X(msvcrt, _ltoa, shim__ltoa)                               \
    X(msvcrt, _ultoa, shim__ultoa)                             \
    X(msvcrt, _itow, shim__itow)                               \
    X(msvcrt, _ltow, shim__ltow)                               \
    X(msvcrt, _ultow, shim__ultow)                             \
    X(msvcrt, _i64toa_s, shim__i64toa_s)                       \
    X(msvcrt, _wfopen, shim__wfopen)                           \
    X(msvcrt, _wfopen_s, shim__wfopen_s)                       \
    X(msvcrt, fgetws, shim_fgetws)                             \
    X(msvcrt, fputws, shim_fputws)                             \
    X(msvcrt, _wsetlocale, shim__wsetlocale)                   \
    X(msvcrt, setlocale, shim_setlocale)                       \
    X(msvcrt, _wgetenv, shim__wgetenv)                         \
    X(msvcrt, _wputenv, shim__wputenv)                         \
    X(msvcrt, localtime, shim_localtime)                       \
    X(msvcrt, gmtime, shim_gmtime)                             \
    X(msvcrt, asctime, shim_asctime)                           \
    X(msvcrt, _wstat, shim__wstat)                             \
    X(msvcrt, qsort, shim_qsort)                               \
    X(msvcrt, bsearch, shim_bsearch)                           \
    X(msvcrt, strcat_s, shim_strcat_s)                         \
    X(msvcrt, strncat_s, shim_strncat_s)                       \
    X(msvcrt, memcpy_s, shim_memcpy_s)                         \
    X(msvcrt, memmove_s, shim_memmove_s)                       \
    X(msvcrt, wcscat_s, shim_wcscat_s)                         \
    X(msvcrt, sprintf_s, kimi_stub_sprintf_s)                       \
    X(msvcrt, swprintf_s, kimi_stub_swprintf_s)                     \
    X(msvcrt, swprintf, kimi_stub_swprintf)                         \
    X(msvcrt, _vsnwprintf, shim__vsnwprintf)                   \
    X(msvcrt, _set_terminate, shim_set_terminate)              \
    X(msvcrt, _get_terminate, shim_get_terminate)              \
    X(msvcrt, ?terminate@@YAXXZ, kimi_cxx_terminate)           \
    X(msvcrt, _XcptFilter, shim__XcptFilter)                   \
    X(msvcrt, _CxxThrowException, shim__CxxThrowException)     \
    X(msvcrt, __CxxFrameHandler4, shim___CxxFrameHandler4)     \
    X(msvcrt, _purecall, shim__purecall)                       \
    X(msvcrt, _callnewh, shim__callnewh)                       \
    X(msvcrt, ??1type_info@@UEAA@XZ, shim__type_info_dtor)     \
    X(msvcrt, __dllonexit, shim___dllonexit)                   \
    /* ---- UCRT: same surface under the api-ms-win-crt-* keys ---- */ \
    X(ucrt, __stdio_common_vswprintf, shim___stdio_common_vswprintf) \
    X(ucrt, __stdio_common_vfwprintf, shim___stdio_common_vfwprintf) \
    X(ucrt, wcstol, shim_wcstol)                               \
    X(ucrt, wcstoul, shim_wcstoul)                             \
    X(ucrt, _wcstoi64, shim__wcstoi64)                         \
    X(ucrt, _wcstoui64, shim__wcstoui64)                       \
    X(ucrt, wcstod, shim_wcstod)                               \
    X(ucrt, _wtoi, shim_wtoi)                                  \
    X(ucrt, _wtoi64, shim__wtoi64)                             \
    X(ucrt, strtol, shim_strtol)                               \
    X(ucrt, strtoul, shim_strtoul)                             \
    X(ucrt, _splitpath_s, shim__splitpath_s)                   \
    X(ucrt, _splitpath, shim__splitpath)                       \
    X(ucrt, _itoa_s, shim__itoa_s)                             \
    X(ucrt, _itoa, shim__itoa)                                 \
    X(ucrt, _ltoa, shim__ltoa)                                 \
    X(ucrt, _ultoa, shim__ultoa)                               \
    X(ucrt, _itow, shim__itow)                                 \
    X(ucrt, _ltow, shim__ltow)                                 \
    X(ucrt, _ultow, shim__ultow)                               \
    X(ucrt, _memicmp, shim__memicmp)                           \
    X(ucrt, _strnicmp, shim__strnicmp)                         \
    X(ucrt, _strncoll, shim__strncoll)                         \
    X(ucrt, _strnicoll, shim__strnicoll)                       \
    X(ucrt, _stricoll, shim_stricoll)                          \
    X(ucrt, _wcsicoll, shim__wcsicoll)                         \
    X(ucrt, _wcsnicoll, shim__wcsnicoll)                       \
    X(ucrt, wcscoll, shim_wcscoll)                             \
    X(ucrt, _wcslwr, shim__wcslwr)                             \
    X(ucrt, _wcsupr, shim__wcsupr)                             \
    X(ucrt, _strlwr, shim__strlwr)                             \
    X(ucrt, _strupr, shim__strupr)                             \
    X(ucrt, strnlen, shim_strnlen)                             \
    X(ucrt, wcsnlen, shim_wcsnlen)                             \
    X(ucrt, strcat_s, shim_strcat_s)                           \
    X(ucrt, strncat_s, shim_strncat_s)                         \
    X(ucrt, memcpy_s, shim_memcpy_s)                           \
    X(ucrt, memmove_s, shim_memmove_s)                         \
    X(ucrt, _wsetlocale, shim__wsetlocale)                     \
    X(ucrt, _wgetenv, shim__wgetenv)                           \
    X(ucrt, _wfopen, shim__wfopen)                             \
    X(ucrt, _wfopen_s, shim__wfopen_s)                         \
    X(ucrt, fgetws, shim_fgetws)                               \
    X(ucrt, fputws, shim_fputws)                               \
    X(ucrt, localtime, shim_localtime)                         \
    X(ucrt, gmtime, shim_gmtime)                               \
    X(ucrt, _wstat, shim__wstat)                               \
    X(ucrt, _wcmdln, &kimi_w32_wcmdln)                          \
    /* ---- kernel32: console, locale, messages (win32_kernel_ext2.c) ---- */ \
    X(kernel32, ReadConsoleW, shim_ReadConsoleW)               \
    X(kernel32, FlushConsoleInputBuffer, shim_FlushConsoleInputBuffer) \
    X(kernel32, PeekConsoleInputW, shim_PeekConsoleInputW)     \
    X(kernel32, ReadConsoleInputW, shim_ReadConsoleInputW)     \
    X(kernel32, GetNumberOfConsoleInputEvents, shim_GetNumberOfConsoleInputEvents) \
    X(kernel32, Beep, shim_Beep)                               \
    X(kernel32, SetConsoleTextAttribute, shim_SetConsoleTextAttribute) \
    X(kernel32, SetConsoleCursorPosition, shim_SetConsoleCursorPosition) \
    X(kernel32, SetConsoleWindowInfo, shim_SetConsoleWindowInfo) \
    X(kernel32, GetConsoleScreenBufferInfoEx, shim_GetConsoleScreenBufferInfoEx) \
    X(kernel32, SetConsoleScreenBufferInfoEx, shim_SetConsoleScreenBufferInfoEx) \
    X(kernel32, GetLargestConsoleWindowSize, shim_GetLargestConsoleWindowSize) \
    X(kernel32, AttachConsole, shim_AttachConsole) \
    X(kernel32, GetConsoleCursorInfo, shim_GetConsoleCursorInfo) \
    X(kernel32, SetConsoleCursorInfo, shim_SetConsoleCursorInfo) \
    X(kernel32, FillConsoleOutputCharacterW, shim_FillConsoleOutputCharacterW) \
    X(kernel32, WriteConsoleOutputCharacterW, shim_WriteConsoleOutputCharacterW) \
    X(kernel32, WriteConsoleOutputAttribute, shim_WriteConsoleOutputAttribute) \
    X(kernel32, ReadConsoleOutputCharacterW, shim_ReadConsoleOutputCharacterW) \
    X(kernel32, ReadConsoleOutputAttribute, shim_ReadConsoleOutputAttribute) \
    X(kernel32, ScrollConsoleScreenBufferW, shim_ScrollConsoleScreenBufferW) \
    X(kernel32, GetCurrentConsoleFontEx, shim_GetCurrentConsoleFontEx) \
    X(kernel32, SetCurrentConsoleFontEx, shim_SetCurrentConsoleFontEx) \
    X(kernel32, GetNumberOfConsoleMouseButtons, shim_GetNumberOfConsoleMouseButtons) \
    X(kernel32, WriteConsoleInputA, shim_WriteConsoleInputA) \
    X(kernel32, WriteConsoleOutputW, shim_WriteConsoleOutputW) \
    X(kernel32, ReadConsoleOutputW, shim_ReadConsoleOutputW) \
    X(kernel32, ScrollConsoleScreenBufferA, shim_ScrollConsoleScreenBufferA) \
    X(kernel32, LocalHandle, shim_LocalHandle) \
    X(kernel32, GetShortPathNameW, shim_GetShortPathNameW) \
    X(kernel32, GetUserPreferredUILanguages, shim_GetUserPreferredUILanguages) \
    X(kernel32, MulDiv, shim_MulDiv) \
    X(kernel32, IsBadReadPtr, shim_IsBadReadPtr) \
    X(kernel32, GlobalAlloc, shim_GlobalAlloc) \
    X(kernel32, GlobalLock, shim_GlobalLock) \
    X(kernel32, GlobalUnlock, shim_GlobalUnlock) \
    X(kernel32, GlobalFree, shim_GlobalFree) \
    X(kernel32, GlobalSize, shim_GlobalSize) \
    X(kernel32, GlobalReAlloc, shim_GlobalReAlloc) \
    X(kernel32, CreateJobObjectA, shim_CreateJobObjectA) \
    X(kernel32, AssignProcessToJobObject, shim_AssignProcessToJobObject) \
    X(kernel32, TerminateJobObject, shim_TerminateJobObject) \
    X(kernel32, CreateTimerQueueTimer, shim_CreateTimerQueueTimer) \
    X(kernel32, DeleteTimerQueueTimer, shim_DeleteTimerQueueTimer) \
    X(kernel32, BackupRead, shim_BackupRead) \
    X(kernel32, BackupSeek, shim_BackupSeek) \
    X(kernel32, DebugBreakProcess, shim_DebugBreakProcess) \
    X(kernel32, GetConsoleCP, shim_GetConsoleCP)               \
    X(kernel32, AllocConsole, shim_AllocConsole)               \
    X(kernel32, FreeConsole, shim_FreeConsole)                 \
    X(kernel32, GetConsoleWindow, shim_GetConsoleWindow)       \
    X(kernel32, SetConsoleTitleW, shim_SetConsoleTitleW)       \
    X(kernel32, SetConsoleTitleA, shim_SetConsoleTitleA)       \
    X(kernel32, GetConsoleTitleW, shim_GetConsoleTitleW)       \
    X(kernel32, GetThreadLocale, shim_GetThreadLocale)         \
    X(kernel32, GetUserDefaultLCID, shim_GetUserDefaultLCID)   \
    X(kernel32, GetSystemDefaultLCID, shim_GetSystemDefaultLCID) \
    X(kernel32, GetUserDefaultUILanguage, shim_GetUserDefaultUILanguage) \
    X(kernel32, GetSystemDefaultUILanguage, shim_GetSystemDefaultUILanguage) \
    X(kernel32, GetSystemDefaultLangID, shim_GetSystemDefaultLangID) \
    X(kernel32, GetUserDefaultLangID, shim_GetUserDefaultLangID) \
    X(kernel32, SetThreadUILanguage, shim_SetThreadUILanguage) \
    X(kernel32, SetThreadPreferredUILanguages, shim_SetThreadPreferredUILanguages) \
    X(kernel32, LCIDToLocaleName, shim_LCIDToLocaleName)       \
    X(kernel32, LocaleNameToLCID, shim_LocaleNameToLCID)       \
    X(kernel32, IsValidLocale, shim_IsValidLocale)             \
    X(kernel32, IsValidLocaleName, shim_IsValidLocaleName)     \
    X(kernel32, GetLocaleInfoW, shim_GetLocaleInfoW)           \
    X(kernel32, GetLocaleInfoEx, shim_GetLocaleInfoEx)         \
    X(kernel32, CompareStringA, shim_CompareStringA)           \
    X(kernel32, CompareStringW, shim_CompareStringW)           \
    X(kernel32, CompareStringOrdinal, shim_CompareStringOrdinal) \
    X(kernel32, FindStringOrdinal, shim_FindStringOrdinal)     \
    X(kernel32, lstrcmpW, shim_lstrcmpW)                       \
    X(kernel32, lstrcmpiW, shim_lstrcmpiW)                     \
    X(kernel32, FoldStringW, shim_FoldStringW)                 \
    X(kernel32, GetStringTypeW, shim_GetStringTypeW)           \
    X(kernel32, FormatMessageW, shim_FormatMessageW)           \
    X(kernel32, FileTimeToSystemTime, shim_FileTimeToSystemTime) \
    X(kernel32, FileTimeToLocalFileTime, shim_FileTimeToLocalFileTime) \
    X(kernel32, LocalFileTimeToFileTime, shim_LocalFileTimeToFileTime) \
    X(kernel32, CompareFileTime, shim_CompareFileTime)         \
    X(kernel32, GetSystemTimePreciseAsFileTime, shim_GetSystemTimePreciseAsFileTime) \
    X(kernel32, HeapSetInformation, shim_HeapSetInformation)   \
    X(kernel32, HeapValidate, shim_HeapValidate)               \
    X(kernel32, GlobalMemoryStatusEx, shim_GlobalMemoryStatusEx) \
    X(kernel32, GetNativeSystemInfo, shim_GetNativeSystemInfo) \
    X(kernel32, GetComputerNameW, shim_GetComputerNameW)       \
    X(kernel32, GetComputerNameExW, shim_GetComputerNameExW)   \
    X(kernel32, GetSystemDirectoryW, shim_GetSystemDirectoryW) \
    X(kernel32, GetSystemDirectoryA, shim_GetSystemDirectoryA) \
    X(kernel32, GetWindowsDirectoryW, shim_GetWindowsDirectoryW) \
    X(kernel32, QueryFullProcessImageNameW, shim_QueryFullProcessImageNameW) \
    X(kernel32, GetProcessTimes, shim_GetProcessTimes)         \
    X(kernel32, OpenProcess, shim_OpenProcess)                 \
    X(kernel32, GetErrorMode, shim_GetErrorMode)               \
    X(kernel32, SetErrorMode, shim_SetErrorMode)               \
    X(kernel32, SetThreadErrorMode, shim_SetThreadErrorMode)   \
    X(kernel32, GetThreadErrorMode, shim_GetThreadErrorMode)   \
    X(kernel32, InitOnceExecuteOnce, shim_InitOnceExecuteOnce) \
    X(kernel32, GetCurrentProcessorNumber, shim_GetCurrentProcessorNumber) \
    X(kernel32, AreFileApisANSI, shim_AreFileApisANSI)         \
    X(kernel32, SetFileApisToANSI, shim_SetFileApisToANSI)     \
    X(kernel32, SetFileApisToOEM, shim_SetFileApisToOEM)       \
    X(kernel32, IsDBCSLeadByte, shim_IsDBCSLeadByte)           \
    X(kernel32, ApiSetQueryApiSetPresence, shim_ApiSetQueryApiSetPresence) \
    X(kernel32, DebugBreak, shim_DebugBreak)                   \
    X(kernel32, OutputDebugStringW, shim_OutputDebugStringW)   \
    X(kernel32, GetProfileStringA, shim_GetProfileStringA)     \
    X(kernel32, GetProfileStringW, shim_GetProfileStringW)     \
    X(kernel32, CreateMutexW, shim_CreateMutexW)               \
    X(kernel32, CreateMutexA, shim_CreateMutexA)               \
    X(kernel32, ReleaseMutex, shim_ReleaseMutex)               \
    X(kernel32, CreateSemaphoreW, shim_CreateSemaphoreW)       \
    X(kernel32, CreateSemaphoreExW, shim_CreateSemaphoreExW)   \
    X(kernel32, ReleaseSemaphore, shim_ReleaseSemaphore)       \
    X(kernel32, OpenEventW, shim_OpenEventW)                   \
    X(kernel32, OpenMutexW, shim_OpenMutexW)                   \
    X(kernel32, PulseEvent, shim_PulseEvent)                   \
    X(kernel32, CreateEventExW, shim_CreateEventExW)           \
    X(kernel32, GetModuleFileNameW, shim_GetModuleFileNameW)   \
    /* ---- kernel32: file system and mapping (win32_kernel_ext3.c) ---- */ \
    X(kernel32, FindFirstFileA, shim_FindFirstFileA)           \
    X(kernel32, FindFirstFileExA, shim_FindFirstFileExA)       \
    X(kernel32, FindNextFileA, shim_FindNextFileA)             \
    X(kernel32, GetTempPathW, shim_GetTempPathW)               \
    X(kernel32, GetTempPathA, shim_GetTempPathA)               \
    X(kernel32, GetTempPath2W, shim_GetTempPath2W)             \
    X(kernel32, GetTempPath2A, shim_GetTempPath2A)             \
    X(kernel32, GetTempFileNameA, shim_GetTempFileNameA)       \
    X(kernel32, GetTempFileNameW, shim_GetTempFileNameW)       \
    X(kernel32, GetFileAttributesW, shim_GetFileAttributesW)   \
    X(kernel32, GetFileAttributesExA, shim_GetFileAttributesExA) \
    X(kernel32, GetFileAttributesExW, shim_GetFileAttributesExW) \
    X(kernel32, GetFileInformationByHandle, shim_GetFileInformationByHandle) \
    X(kernel32, GetLongPathNameW, shim_GetLongPathNameW)       \
    X(kernel32, GetLongPathNameA, shim_GetLongPathNameA)       \
    X(kernel32, CreateDirectoryW, shim_CreateDirectoryW)       \
    X(kernel32, RemoveDirectoryW, shim_RemoveDirectoryW)       \
    X(kernel32, CopyFileW, shim_CopyFileW)                     \
    X(kernel32, MoveFileW, shim_MoveFileW)                     \
    X(kernel32, GetDriveTypeW, shim_GetDriveTypeW)             \
    X(kernel32, GetDriveTypeA, shim_GetDriveTypeA)             \
    X(kernel32, GetDiskFreeSpaceA, shim_GetDiskFreeSpaceA)     \
    X(kernel32, GetDiskFreeSpaceExW, shim_GetDiskFreeSpaceExW) \
    X(kernel32, CreateFileMappingA, shim_CreateFileMappingA)   \
    X(kernel32, CreateFileMappingW, shim_CreateFileMappingW)   \
    X(kernel32, OpenFileMappingA, shim_OpenFileMappingA)       \
    X(kernel32, OpenFileMappingW, shim_OpenFileMappingW)       \
    X(kernel32, MapViewOfFile, shim_MapViewOfFile)             \
    X(kernel32, MapViewOfFileEx, shim_MapViewOfFileEx)         \
    X(kernel32, UnmapViewOfFile, shim_UnmapViewOfFile)         \
    X(kernel32, FlushViewOfFile, shim_FlushViewOfFile)         \
    X(kernel32, GetOverlappedResult, shim_GetOverlappedResult) \
    X(kernel32, LockFile, shim_LockFile)                       \
    X(kernel32, UnlockFile, shim_UnlockFile)                   \
    X(kernel32, ResolveDelayLoadedAPI, shim_ResolveDelayLoadedAPI) \
    X(kernel32, DelayLoadFailureHook, shim_DelayLoadFailureHook) \
    X(kernel32, GetVersionExW, shim_GetVersionExW)             \
    X(kernel32, GetProcessId, shim_GetProcessId)               \
    X(kernel32, GetExitCodeProcess, shim_GetExitCodeProcess)   \
    X(kernel32, SetHandleCount, shim_SetHandleCount)           \
    /* ---- ntdll: memory, version, heap and string helpers ---- */ \
    X(ntdll, RtlZeroMemory, shim_RtlZeroMemory)                \
    X(ntdll, RtlFillMemory, shim_RtlFillMemory2)               \
    X(ntdll, RtlCopyMemory, shim_RtlCopyMemory)                \
    X(ntdll, RtlMoveMemory, shim_RtlMoveMemory)                \
    X(ntdll, RtlCompareMemory, shim_RtlCompareMemory)          \
    X(ntdll, RtlCompareMemoryUlong, shim_RtlCompareMemoryUlong) \
    X(ntdll, RtlEqualMemory, shim_RtlEqualMemory)              \
    X(ntdll, RtlCaptureContext, shim_RtlCaptureContext)        \
    X(ntdll, RtlLookupFunctionEntry, shim_RtlLookupFunctionEntry) \
    X(ntdll, RtlVirtualUnwind, shim_RtlVirtualUnwind)          \
    X(ntdll, RtlUnwindEx, shim_RtlUnwindEx)                    \
    X(ntdll, RtlUnwind, shim_RtlUnwind)                        \
    X(ntdll, RtlRestoreContext, shim_RtlRestoreContext)        \
    X(ntdll, RtlImageNtHeader, shim_RtlImageNtHeader)          \
    X(ntdll, RtlImageDirectoryEntryToData, shim_RtlImageDirectoryEntryToData) \
    X(ntdll, RtlPcToFileHeader, shim_RtlPcToFileHeader)        \
    X(ntdll, RtlGetVersion, shim_RtlGetVersion)                \
    X(ntdll, RtlVerifyVersionInfo, shim_RtlVerifyVersionInfo)  \
    X(ntdll, RtlAllocateHeap, shim_RtlAllocateHeap)            \
    X(ntdll, RtlFreeHeap, shim_RtlFreeHeap)                    \
    X(ntdll, RtlReAllocateHeap, shim_RtlReAllocateHeap)        \
    X(ntdll, RtlSizeHeap, shim_RtlSizeHeap)                    \
    X(ntdll, RtlGetLastWin32Error, shim_RtlGetLastWin32Error)  \
    X(ntdll, RtlSetLastWin32Error, shim_RtlSetLastWin32Error)  \
    X(ntdll, RtlRestoreLastWin32Error, shim_RtlRestoreLastWin32Error) \
    X(ntdll, RtlInitUnicodeString, shim_RtlInitUnicodeString)  \
    X(ntdll, RtlMultiByteToUnicodeN, shim_RtlMultiByteToUnicodeN) \
    X(ntdll, RtlUnicodeToMultiByteN, shim_RtlUnicodeToMultiByteN) \
    X(ntdll, RtlUnicodeToOemN, shim_RtlUnicodeToOemN)          \
    X(ntdll, RtlOemStringToUnicodeString, shim_RtlOemStringToUnicodeString) \
    X(ntdll, RtlTimeToSecondsSince1970, shim_RtlTimeToSecondsSince1970) \
    X(ntdll, RtlNtStatusToDosError, shim_RtlNtStatusToDosError) \
    X(ntdll, NtQuerySystemTime, shim_NtQuerySystemTime)        \
    X(ntdll, NtQuerySystemInformationEx, shim_NtQuerySystemInformationEx) \
    X(ntdll, NtQuerySystemInformation, shim_NtQuerySystemInformation) \
    X(ntdll, NtQueryInformationProcess, shim_NtQueryInformationProcess) \
    X(ntdll, NtClose, shim_NtClose)                            \
    X(ntdll, NtCreateFile, shim_NtCreateFile)                  \
    X(ntdll, NtOpenFile, shim_NtOpenFile)                      \
    X(ntdll, NtQueryVolumeInformationFile, shim_NtQueryVolumeInformationFile) \
    X(ntdll, NtQueryInformationFile, shim_NtQueryInformationFile) \
    X(ntdll, NtQueryDirectoryFile, shim_NtQueryDirectoryFile)  \
    X(ntdll, DbgPrint, shim_DbgPrint)                          \
    X(ntdll, DbgPrintEx, shim_DbgPrintEx)                      \
    X(ntdll, WinSqmIncrementDWORD, shim_WinSqmIncrementDWORD)  \
    /* ---- sspicli: dispatch table with honest failures (win32_sspi.c) ---- */ \
    X(sspicli, InitSecurityInterfaceW, shim_InitSecurityInterfaceW) \
    X(sspicli, InitSecurityInterfaceA, shim_InitSecurityInterfaceA) \
    X(sspicli, LsaOpenPolicy, shim_LsaOpenPolicy)              \
    X(sspicli, LsaClose, shim_LsaClose)                        \
    X(sspicli, LsaQueryInformationPolicy, shim_LsaQueryInformationPolicy) \
    X(sspicli, LsaFreeMemory, shim_LsaFreeMemory)              \
    X(sspicli, LsaEnumerateAccountRights, shim_LsaEnumerateAccountRights) \
    X(sspicli, LsaAddAccountRights, shim_LsaAddAccountRights)  \
    X(sspicli, LsaRemoveAccountRights, shim_LsaRemoveAccountRights) \
    X(advapi32, RegOpenKeyExW, shim_RegOpenKeyExW) \
    X(advapi32, RegOpenKeyExA, shim_RegOpenKeyExA) \
    X(advapi32, RegOpenKeyW, shim_RegOpenKeyW) \
    X(advapi32, RegOpenKeyA, shim_RegOpenKeyA) \
    X(advapi32, RegCloseKey, shim_RegCloseKey) \
    X(advapi32, RegQueryValueExW, shim_RegQueryValueExW) \
    X(advapi32, RegQueryValueExA, shim_RegQueryValueExA) \
    X(advapi32, RegQueryValueW, shim_RegQueryValueW) \
    X(advapi32, RegQueryValueA, shim_RegQueryValueA) \
    X(advapi32, RegSetValueExW, shim_RegSetValueExW) \
    X(advapi32, RegSetValueW, shim_RegSetValueW) \
    X(advapi32, RegCreateKeyExW, shim_RegCreateKeyExW) \
    X(advapi32, RegCreateKeyExA, shim_RegCreateKeyExA) \
    X(advapi32, RegDeleteKeyW, shim_RegDeleteKeyW) \
    X(advapi32, RegDeleteValueW, shim_RegDeleteValueW) \
    X(advapi32, RegEnumKeyExW, shim_RegEnumKeyExW) \
    X(advapi32, RegEnumValueW, shim_RegEnumValueW) \
    X(advapi32, RegQueryInfoKeyW, shim_RegQueryInfoKeyW) \
    X(advapi32, RegGetValueW, shim_RegGetValueW) \
    X(advapi32, IsTextUnicode, shim_IsTextUnicode) \
    X(user32, CharUpperBuffW, shim_CharUpperBuffW) \
    X(user32, CharLowerBuffW, shim_CharLowerBuffW) \
    X(user32, CharUpperBuffA, shim_CharUpperBuffA) \
    X(user32, CharLowerBuffA, shim_CharLowerBuffA) \
    X(user32, LoadStringW, shim_LoadStringW) \
    X(user32, LoadStringA, shim_LoadStringA) \
    X(user32, MessageBoxW, shim_MessageBoxW) \
    X(user32, MessageBoxA, shim_MessageBoxA) \
    X(user32, MessageBeep, shim_MessageBeep) \
    X(user32, GetDesktopWindow, shim_GetDesktopWindow) \
    X(user32, GetSystemMetrics, shim_GetSystemMetrics) \
    X(kernel32, GetEnvironmentVariableW, shim_GetEnvironmentVariableW) \
    X(kernel32, GetCurrentDirectoryW, shim_GetCurrentDirectoryW) \
    X(kernel32, FindFirstFileExW, shim_FindFirstFileExW) \
    X(kernel32, GetTimeFormatW, shim_GetTimeFormatW) \
    X(kernel32, GetDateFormatW, shim_GetDateFormatW) \
    X(kernel32, CreateThreadpoolTimer, shim_CreateThreadpoolTimer) \
    X(kernel32, SetThreadpoolTimer, shim_SetThreadpoolTimer) \
    X(kernel32, WaitForThreadpoolTimerCallbacks, shim_WaitForThreadpoolTimerCallbacks) \
    X(kernel32, CloseThreadpoolTimer, shim_CloseThreadpoolTimer) \
    X(kernel32, IsThreadpoolTimerSet, shim_IsThreadpoolTimerSet) \
    X(kernel32, CreateThreadpoolWait, shim_CreateThreadpoolWait) \
    X(kernel32, SetThreadpoolWait, shim_SetThreadpoolWait) \
    X(kernel32, WaitForThreadpoolWaitCallbacks, shim_WaitForThreadpoolWaitCallbacks) \
    X(kernel32, CloseThreadpoolWait, shim_CloseThreadpoolWait) \
    X(kernel32, CreateThreadpoolWork, shim_CreateThreadpoolWork) \
    X(kernel32, SubmitThreadpoolWork, shim_SubmitThreadpoolWork) \
    X(kernel32, WaitForThreadpoolWorkCallbacks, shim_WaitForThreadpoolWorkCallbacks) \
    X(kernel32, CloseThreadpoolWork, shim_CloseThreadpoolWork) \
    X(kernel32, TrySubmitThreadpoolCallback, shim_TrySubmitThreadpoolCallback) \
    X(kernel32, CreateThreadpoolCleanupGroup, shim_CreateThreadpoolCleanupGroup) \
    X(kernel32, CloseThreadpoolCleanupGroup, shim_CloseThreadpoolCleanupGroup) \
    X(kernel32, CloseThreadpoolCleanupGroupMembers, shim_CloseThreadpoolCleanupGroupMembers) \
    X(kernel32, SetThreadpoolCallbackCleanupGroup, shim_SetThreadpoolCallbackCleanupGroup) \
    X(kernel32, CreateThreadpool, shim_CreateThreadpool) \
    X(kernel32, CloseThreadpool, shim_CloseThreadpool) \
    X(kernel32, FindFirstChangeNotificationW, shim_FindFirstChangeNotificationW) \
    X(kernel32, FindNextChangeNotification, shim_FindNextChangeNotification) \
    X(kernel32, FindCloseChangeNotification, shim_FindCloseChangeNotification) \
    X(kernel32, OpenSemaphoreW, shim_OpenSemaphoreW) \
    X(kernel32, OpenSemaphoreA, shim_OpenSemaphoreA) \
    /* ---- version.dll (VS_VERSIONINFO reader, win32_version.c) ---- */ \
    X(version, GetFileVersionInfoSizeW, shim_GetFileVersionInfoSizeW) \
    X(version, GetFileVersionInfoSizeA, shim_GetFileVersionInfoSizeA) \
    X(version, GetFileVersionInfoSizeExW, shim_GetFileVersionInfoSizeExW) \
    X(version, GetFileVersionInfoSizeExA, shim_GetFileVersionInfoSizeExA) \
    X(version, GetFileVersionInfoW, shim_GetFileVersionInfoW) \
    X(version, GetFileVersionInfoA, shim_GetFileVersionInfoA) \
    X(version, GetFileVersionInfoExW, shim_GetFileVersionInfoExW) \
    X(version, GetFileVersionInfoExA, shim_GetFileVersionInfoExA) \
    X(version, VerQueryValueW, shim_VerQueryValueW) \
    X(version, VerQueryValueA, shim_VerQueryValueA) \
    X(version, VerLanguageNameW, shim_VerLanguageNameW) \
    /* ---- shlwapi.dll string helpers (win32_shlwapi.c) ---- */ \
    X(shlwapi, StrTrimW, shim_StrTrimW) \
    X(shlwapi, StrTrimA, shim_StrTrimA) \
    X(shlwapi, StrCmpW, shim_StrCmpW) \
    X(shlwapi, StrCmpIW, shim_StrCmpIW) \
    X(shlwapi, StrCmpA, shim_StrCmpA) \
    X(shlwapi, StrCmpIA, shim_StrCmpIA) \
    X(shlwapi, PathFindFileNameW, shim_PathFindFileNameW) \
    X(shlwapi, PathFindFileNameA, shim_PathFindFileNameA) \
    /* ---- user32 character helpers (win32_user32.c) ---- */ \
    X(user32, CharUpperW, shim_CharUpperW) \
    X(user32, CharLowerW, shim_CharLowerW) \
    X(user32, CharUpperA, shim_CharUpperA) \
    X(user32, CharLowerA, shim_CharLowerA) \
    X(user32, CharNextW, shim_CharNextW) \
    X(user32, CharPrevW, shim_CharPrevW) \
    X(user32, CharNextA, shim_CharNextA) \
    X(user32, CharPrevA, shim_CharPrevA) \
    /* ---- legacy kernel32 aliases of the registry entry points ---- */ \
    X(kernel32, RegOpenKeyExW, shim_RegOpenKeyExW) \
    X(kernel32, RegOpenKeyExA, shim_RegOpenKeyExA) \
    X(kernel32, RegOpenKeyW, shim_RegOpenKeyW) \
    X(kernel32, RegCloseKey, shim_RegCloseKey) \
    X(kernel32, RegQueryValueExW, shim_RegQueryValueExW) \
    X(kernel32, RegQueryValueExA, shim_RegQueryValueExA) \
    X(kernel32, GenerateConsoleCtrlEvent, shim_GenerateConsoleCtrlEvent) \
    /* ---- ntdll alias of the version mask helper ---- */ \
    X(ntdll, VerSetConditionMask, shim_VerSetConditionMask) \
    X(kernel32, FindResourceW, shim_FindResourceW) \
    X(kernel32, FindResourceA, shim_FindResourceA) \
    X(kernel32, FindResourceExW, shim_FindResourceExW) \
    X(kernel32, FindResourceExA, shim_FindResourceExA) \
    X(kernel32, LoadResource, shim_LoadResource) \
    X(kernel32, LockResource, shim_LockResource) \
    X(kernel32, SizeofResource, shim_SizeofResource) \
    X(kernel32, FreeResource, shim_FreeResource) \
    X(kernel32, CreateMutexExW, shim_CreateMutexExW) \
    X(kernel32, K32GetProcessImageFileNameW, shim_K32GetProcessImageFileNameW) \
    X(msvcrt, vfwprintf, shim_vfwprintf) \
    X(msvcrt, _swab, shim__swab) \
    X(msvcrt, ??0exception@@QEAA@AEBQEBDH@Z, shim__cxx_init_exception) \
    X(msvcrt, ??0exception@@QEAA@AEBQEBD@Z, shim__cxx_init_exception) \
    X(msvcrt, ?what@exception@@UEBAPEBDXZ, shim__cxx_exception_what) \
    X(msvcrt, ??3@YAXPEAX@Z, shim__cxx_operator_delete) \
    X(msvcrt, wcscpy, shim_wcscpy) \
    X(msvcrt, wcsncpy, shim_wcsncpy) \
    X(msvcrt, wcscat, shim_wcscat) \
    X(msvcrt, wcsncat, shim_wcsncat) \
    X(msvcrt, wmemcpy, shim_wmemcpy) \
    X(msvcrt, wmemmove, shim_wmemmove) \
    X(msvcrt, wmemset, shim_wmemset) \
    X(msvcrt, wmemcmp, shim_wmemcmp) \
    X(msvcrt, wmemchr, shim_wmemchr) \
    X(msvcrt, wctype, shim_wctype) \
    X(msvcrt, iswctype, shim_iswctype) \
    /* ---- busybox-w32 compatibility surface (win32_compat_*.c) ---- */ \
    X(kernel32, CreateConsoleScreenBuffer, shim_CreateConsoleScreenBuffer) \
    X(kernel32, CreateNamedPipeA, shim_CreateNamedPipeA) \
    X(kernel32, ConnectNamedPipe, shim_ConnectNamedPipe) \
    X(kernel32, DisconnectNamedPipe, shim_DisconnectNamedPipe) \
    X(kernel32, WaitNamedPipeA, shim_WaitNamedPipeA) \
    X(kernel32, WaitNamedPipeW, shim_WaitNamedPipeW) \
    X(kernel32, CreatePipe, shim_CreatePipe) \
    X(kernel32, CreateProcessA, shim_CreateProcessA) \
    X(kernel32, CreateRemoteThread, shim_CreateRemoteThread) \
    X(kernel32, DeviceIoControl, shim_DeviceIoControl) \
    X(kernel32, FillConsoleOutputAttribute, shim_FillConsoleOutputAttribute) \
    X(kernel32, FillConsoleOutputCharacterA, shim_FillConsoleOutputCharacterA) \
    X(kernel32, FindFirstVolumeA, shim_FindFirstVolumeA) \
    X(kernel32, FindFirstVolumeW, shim_FindFirstVolumeW) \
    X(kernel32, FindNextVolumeA, shim_FindNextVolumeA) \
    X(kernel32, FindNextVolumeW, shim_FindNextVolumeW) \
    X(kernel32, FindVolumeClose, shim_FindVolumeClose) \
    X(kernel32, GetCompressedFileSizeA, shim_GetCompressedFileSizeA) \
    X(kernel32, GetConsoleTitleA, shim_GetConsoleTitleA) \
    X(kernel32, GetDiskFreeSpaceExA, shim_GetDiskFreeSpaceExA) \
    X(kernel32, GetLogicalDrives, shim_GetLogicalDrives) \
    X(kernel32, GetProcessAffinityMask, shim_GetProcessAffinityMask) \
    X(kernel32, GetVolumeInformationA, shim_GetVolumeInformationA) \
    X(kernel32, GetVolumeInformationW, shim_GetVolumeInformationW) \
    X(kernel32, GetVolumeNameForVolumeMountPointA, shim_GetVolumeNameForVolumeMountPointA) \
    X(kernel32, GetVolumeNameForVolumeMountPointW, shim_GetVolumeNameForVolumeMountPointW) \
    X(kernel32, GetVolumePathNamesForVolumeNameA, shim_GetVolumePathNamesForVolumeNameA) \
    X(kernel32, GetVolumePathNamesForVolumeNameW, shim_GetVolumePathNamesForVolumeNameW) \
    X(kernel32, IsValidCodePage, shim_IsValidCodePage) \
    X(kernel32, IsWow64Process, shim_IsWow64Process) \
    X(kernel32, LockFileEx, shim_LockFileEx) \
    X(kernel32, MoveFileExA, shim_MoveFileExA) \
    X(kernel32, Process32First, shim_Process32First) \
    X(kernel32, Process32Next, shim_Process32Next) \
    X(kernel32, ReadConsoleInputA, shim_ReadConsoleInputA) \
    X(kernel32, ReadDirectoryChangesW, shim_ReadDirectoryChangesW) \
    X(kernel32, ReadProcessMemory, shim_ReadProcessMemory) \
    X(kernel32, SetConsoleActiveScreenBuffer, shim_SetConsoleActiveScreenBuffer) \
    X(kernel32, SetConsoleCP, shim_SetConsoleCP) \
    X(kernel32, SetConsoleScreenBufferSize, shim_SetConsoleScreenBufferSize) \
    X(kernel32, SetEnvironmentVariableA, shim_SetEnvironmentVariableA) \
    X(kernel32, SetFileAttributesA, shim_SetFileAttributesA) \
    X(kernel32, SetHandleInformation, shim_SetHandleInformation) \
    X(kernel32, SetSystemTime, shim_SetSystemTime) \
    X(msvcrt, _access, shim__access) \
    X(msvcrt, _chdir, shim__chdir) \
    X(msvcrt, _chmod, shim__chmod) \
    X(msvcrt, _creat, shim__creat) \
    X(msvcrt, _ctime64, shim__ctime64) \
    X(msvcrt, _dup, shim__dup) \
    X(msvcrt, _dup2, shim__dup2) \
    X(msvcrt, fcntl, shim_fcntl) \
    X(msvcrt, _fcntl, shim_fcntl) \
    X(msvcrt, _filbuf, shim__filbuf) \
    X(msvcrt, _getche, shim__getche) \
    X(msvcrt, _getcwd, shim__getcwd) \
    X(msvcrt, _gmtime64, shim__gmtime64) \
    X(msvcrt, _localtime64, shim__localtime64) \
    X(msvcrt, _mktemp, shim__mktemp) \
    X(msvcrt, _mktime64, shim__mktime64) \
    X(msvcrt, _open, shim__open) \
    X(msvcrt, _open_osfhandle, shim__open_osfhandle) \
    X(msvcrt, _pipe, shim__pipe) \
    X(msvcrt, _rmdir, shim__rmdir) \
    X(msvcrt, _setjmp, shim__setjmp) \
    X(msvcrt, _spawnve, shim__spawnve) \
    X(msvcrt, _strtoi64, shim__strtoi64) \
    X(msvcrt, _strtoui64, shim__strtoui64) \
    X(msvcrt, _telli64, shim__telli64) \
    X(msvcrt, _tzset, shim__tzset) \
    X(msvcrt, _umask, shim__umask) \
    X(msvcrt, _vscprintf, shim__vscprintf) \
    X(msvcrt, ldexp, shim_ldexp) \
    X(msvcrt, longjmp, shim_longjmp) \
    X(msvcrt, memchr, shim_memchr) \
    X(msvcrt, rand, shim_rand) \
    X(msvcrt, srand, shim_srand) \
    X(msvcrt, sscanf, kimi_stub_sscanf) \
    X(msvcrt, strtok, shim_strtok) \
    X(ws2, WSASocketA, shim_WSASocketA) \
    X(ws2, gethostbyaddr, shim_gethostbyaddr) \
    X(ws2, getnameinfo, shim_getnameinfo) \
    X(ws2, WSAAddressToStringA, shim_WSAAddressToStringA) \
    /* ---- kernel32 wave 2: the surface sqlite3 / vim / rg ask for ---- \
     * \
     * These are answered from the host (paths, clock, randomness, stat) or \
     * with the honest synchronous answer; the no-ops are listed in \
     * tools/win32/README.md under "Deliberate no-ops". */ \
    X(kernel32, SetCurrentDirectoryW, shim_SetCurrentDirectoryW) \
    X(kernel32, SetEnvironmentVariableW, shim_SetEnvironmentVariableW) \
    X(kernel32, SetFileAttributesW, shim_SetFileAttributesW) \
    X(kernel32, GetDiskFreeSpaceW, shim_GetDiskFreeSpaceW) \
    X(kernel32, GetTimeZoneInformation, shim_GetTimeZoneInformation) \
    X(kernel32, SystemTimeToTzSpecificLocalTime, shim_SystemTimeToTzSpecificLocalTime) \
    X(kernel32, LCMapStringW, shim_LCMapStringW) \
    X(kernel32, EnumSystemLocalesW, shim_EnumSystemLocalesW) \
    X(kernel32, HeapCompact, shim_HeapCompact) \
    X(kernel32, InterlockedPushEntrySList, shim_InterlockedPushEntrySList) \
    X(kernel32, InterlockedFlushSList, shim_InterlockedFlushSList) \
    X(kernel32, UnlockFileEx, shim_UnlockFileEx) \
    X(kernel32, GetFileInformationByHandleEx, shim_GetFileInformationByHandleEx) \
    X(kernel32, SetFileInformationByHandle, shim_SetFileInformationByHandle) \
    X(kernel32, GetFinalPathNameByHandleW, shim_GetFinalPathNameByHandleW) \
    X(kernel32, ResumeThread, shim_ResumeThread) \
    X(kernel32, FreeLibraryAndExitThread, shim_FreeLibraryAndExitThread) \
    X(kernel32, FlsAlloc, shim_FlsAlloc) \
    X(kernel32, FlsGetValue, shim_FlsGetValue) \
    X(kernel32, FlsSetValue, shim_FlsSetValue) \
    X(kernel32, FlsFree, shim_FlsFree) \
    X(kernel32, WakeByAddressSingle, shim_WakeByAddressSingle) \
    X(kernel32, WakeByAddressAll, shim_WakeByAddressAll) \
    X(kernel32, WaitOnAddress, shim_WaitOnAddress) \
    X(kernel32, SwitchToThread, shim_SwitchToThread) \
    X(kernel32, SetThreadStackGuarantee, shim_SetThreadStackGuarantee) \
    X(kernel32, InitializeProcThreadAttributeList, shim_InitializeProcThreadAttributeList) \
    X(kernel32, UpdateProcThreadAttribute, shim_UpdateProcThreadAttribute) \
    X(kernel32, DeleteProcThreadAttributeList, shim_DeleteProcThreadAttributeList) \
    X(kernel32, AddVectoredExceptionHandler, shim_AddVectoredExceptionHandler) \
    X(kernel32, RemoveVectoredExceptionHandler, shim_RemoveVectoredExceptionHandler) \
    X(kernel32, CreateWaitableTimerExW, shim_CreateWaitableTimerExW) \
    X(kernel32, SetWaitableTimer, shim_SetWaitableTimer) \
    X(kernel32, ReadFileEx, shim_ReadFileEx) \
    X(kernel32, WriteFileEx, shim_WriteFileEx) \
    X(kernel32, CreateNamedPipeW, shim_CreateNamedPipeW) \
    X(kernel32, CreateProcessW, shim_CreateProcessW) \
    /* ntdll exports these, but the imports come from kernel32.dll (sqlite3 \
     * does exactly this), so the same shim is bound under both keys. */ \
    X(kernel32, RtlUnwind, shim_RtlUnwind) \
    X(kernel32, RtlPcToFileHeader, shim_RtlPcToFileHeader) \
    X(bcrypt, ProcessPrng, shim_ProcessPrng) \
    X(userenv, GetUserProfileDirectoryW, shim_GetUserProfileDirectoryW) \
    /* ---- ucrt spellings of names the layer already implements ----     \
     * Modern tools import the api-ms-win-crt set, which kimi_module_key   \
     * folds to "ucrt".  Registering the same implementations under ucrt   \
     * is what let sqlite3/rg/vim/openssl see atoi/strncpy/signal instead  \
     * of "unresolved imports" (they bound the msvcrt aliases before). */ \
    X(ucrt, atoi, shim_atoi) \
    X(ucrt, atol, shim_atol) \
    X(ucrt, strncpy, shim_strncpy) \
    X(ucrt, isspace, shim_isspace) \
    X(ucrt, isdigit, shim_isdigit) \
    X(ucrt, tolower, shim_tolower) \
    X(ucrt, signal, shim_signal) \
    X(ucrt, raise, shim_raise) \
    X(ucrt, _endthreadex, shim__endthreadex) \
    X(ucrt, _chmod, shim__chmod) \
    X(ucrt, setbuf, shim_setbuf) \
    X(ucrt, wcslen, shim_wcslen) \
    X(ucrt, longjmp, shim_longjmp) \
    X(ucrt, __C_specific_handler, shim___C_specific_handler) \
    X(ucrt, localeconv, shim_localeconv) \
    X(ucrt, perror, shim_perror) \
    X(ucrt, _tzset, shim__tzset) \
    X(ucrt, _localtime64, shim__localtime64) \
    X(ucrt, _gmtime64, shim__gmtime64) \
    X(ucrt, __p___argv, shim___p___argv) \
    X(ucrt, _lock_file, shim__lock_file) \
    X(ucrt, _unlock_file, shim__unlock_file) \
    X(ucrt, rand_s, shim_rand_s) \
    X(ucrt, _wassert, shim__wassert) \
    X(ucrt, _mkgmtime64, shim__mkgmtime64) \
    X(ucrt, wcrtomb, shim_wcrtomb) \
    X(ucrt, mbrtowc, shim_mbrtowc) \
    X(ucrt, _seh_filter_dll, shim__seh_filter_dll) \
    X(ucrt, __intrinsic_setjmpex, shim__setjmp) \
    X(ucrt, __p__environ, shim___p__environ) \
    X(ucrt, __p__wenviron, shim___p__wenviron) \
    X(ucrt, __stdio_common_vsscanf, shim___stdio_common_vsscanf) \
    X(ucrt, __stdio_common_vsprintf_s, shim___stdio_common_vsprintf_s) \
    X(ucrt, _stat64i32, shim__stat64i32) \
    X(ucrt, _fstat64i32, shim__fstat64i32) \
    X(kernel32, CreateSemaphoreA, shim_CreateSemaphoreA) \
    X(kernel32, VirtualLock, shim_VirtualLock) \
    X(kernel32, VirtualUnlock, shim_VirtualUnlock) \
    /* ---- honest-failure modules (see win32_unsupported.c) ---- */ \
    X(crypt32, CryptDecodeObjectEx, shim_CryptDecodeObjectEx)  \
    X(crypt32, CertFreeCertificateContext, shim_CertFreeCertificateContext) \
    X(crypt32, CertCloseStore, shim_CertCloseStore)            \
    X(crypt32, CertGetCertificateChain, shim_CertGetCertificateChain) \
    X(crypt32, CertFindCertificateInStore, shim_CertFindCertificateInStore) \
    X(crypt32, CertOpenStore, shim_CertOpenStore)              \
    X(crypt32, CertFindExtension, shim_CertFindExtension)      \
    X(crypt32, CertFreeCertificateChainEngine, shim_CertFreeCertificateChainEngine) \
    X(crypt32, CertAddCertificateContextToStore, shim_CertAddCertificateContextToStore) \
    X(crypt32, CryptQueryObject, shim_CryptQueryObject)        \
    X(crypt32, CertCreateCertificateChainEngine, shim_CertCreateCertificateChainEngine) \
    X(crypt32, CertGetNameStringW, shim_CertGetNameStringW)    \
    X(crypt32, CertFreeCertificateChain, shim_CertFreeCertificateChain) \
    X(crypt32, CertEnumCertificatesInStore, shim_CertEnumCertificatesInStore) \
    X(crypt32, CryptStringToBinaryW, shim_CryptStringToBinaryW) \
    X(crypt32, PFXImportCertStore, shim_PFXImportCertStore)    \
    X(cryptoapi, CryptAcquireContextW, shim_CryptAcquireContextW) \
    X(cryptoapi, CryptDestroyHash, shim_CryptDestroyHash)      \
    X(cryptoapi, CryptCreateHash, shim_CryptCreateHash)        \
    X(cryptoapi, CryptHashData, shim_CryptHashData)            \
    X(cryptoapi, CryptReleaseContext, shim_CryptReleaseContext) \
    X(advapi32, CryptAcquireContextW, shim_CryptAcquireContextW) \
    X(advapi32, CryptAcquireContextA, shim_CryptAcquireContextA) \
    X(advapi32, CryptReleaseContext, shim_CryptReleaseContext) \
    X(advapi32, CryptGenRandom, shim_CryptGenRandom) \
    X(cryptoapi, CryptGenRandom, shim_CryptGenRandom) \
    X(cryptoapi, CryptGetHashParam, shim_CryptGetHashParam)    \
    X(iphlpapi, if_nametoindex, shim_if_nametoindex)             \
    X(kernel32, GetHandleInformation, shim_GetHandleInformation)  \
    X(kernel32, TerminateThread, shim_TerminateThread)            \
    X(ucrt, _lseek, shim__lseek)                                  \
    X(msvcrt, _assert, shim_msvcrt__assert) \
    X(msvcrt, _fstat, shim_msvcrt__fstat) \
    X(msvcrt, _wcsdup, shim_msvcrt__wcsdup) \
    X(msvcrt, fwprintf, shim_msvcrt_fwprintf) \
    X(msvcrt, _wgetcwd, shim_msvcrt__wgetcwd) \
    X(msvcrt, _wopen, shim_msvcrt__wopen) \
    X(msvcrt, fputwc, shim_msvcrt_fputwc) \
    X(msvcrt, mbstowcs, shim_msvcrt_mbstowcs) \
    X(kernel32, EnumResourceLanguagesA, shim_kernel32_EnumResourceLanguagesA) \
    X(kernel32, EnumSystemLocalesA, shim_kernel32_EnumSystemLocalesA) \
    X(kernel32, GetLocaleInfoA, shim_kernel32_GetLocaleInfoA) \
    X(gdi32, GetNearestColor, shim_gdi32_GetNearestColor) \
    X(gdi32, StartPage, shim_gdi32_StartPage) \
    X(gdi32, EndDoc, shim_gdi32_EndDoc) \
    X(gdi32, EnumFontFamiliesW, shim_gdi32_EnumFontFamiliesW) \
    X(gdi32, GetTextExtentPointW, shim_gdi32_GetTextExtentPointW) \
    X(gdi32, GetTextExtentPoint32W, shim_gdi32_GetTextExtentPoint32W) \
    X(gdi32, SelectObject, shim_gdi32_SelectObject) \
    X(gdi32, CreateFontIndirectA, shim_gdi32_CreateFontIndirectA) \
    X(gdi32, CreateFontIndirectW, shim_gdi32_CreateFontIndirectW) \
    X(gdi32, DeleteDC, shim_gdi32_DeleteDC) \
    X(gdi32, TextOutW, shim_gdi32_TextOutW) \
    X(gdi32, SetTextColor, shim_gdi32_SetTextColor) \
    X(gdi32, SetBkMode, shim_gdi32_SetBkMode) \
    X(gdi32, SetBkColor, shim_gdi32_SetBkColor) \
    X(gdi32, DeleteObject, shim_gdi32_DeleteObject) \
    X(gdi32, ExtTextOutW, shim_gdi32_ExtTextOutW) \
    X(gdi32, ExtTextOutA, shim_gdi32_ExtTextOutA) \
    X(gdi32, GetTextMetricsA, shim_gdi32_GetTextMetricsA) \
    X(gdi32, SetTextAlign, shim_gdi32_SetTextAlign) \
    X(gdi32, SetAbortProc, shim_gdi32_SetAbortProc) \
    X(gdi32, StartDocW, shim_gdi32_StartDocW) \
    X(gdi32, EndPage, shim_gdi32_EndPage) \
    X(gdi32, SetPixel, shim_gdi32_SetPixel) \
    X(gdi32, GetDCOrgEx, shim_gdi32_GetDCOrgEx) \
    X(gdi32, CreateCompatibleDC, shim_gdi32_CreateCompatibleDC) \
    X(gdi32, CreateFontA, shim_gdi32_CreateFontA) \
    X(gdi32, BitBlt, shim_gdi32_BitBlt) \
    X(gdi32, GetCurrentObject, shim_gdi32_GetCurrentObject) \
    X(gdi32, GetBkMode, shim_gdi32_GetBkMode) \
    X(gdi32, CreateSolidBrush, shim_gdi32_CreateSolidBrush) \
    X(gdi32, MoveToEx, shim_gdi32_MoveToEx) \
    X(gdi32, GetObjectW, shim_gdi32_GetObjectW) \
    X(gdi32, CreatePen, shim_gdi32_CreatePen) \
    X(gdi32, LineTo, shim_gdi32_LineTo) \
    X(gdi32, GetTextExtentPointA, shim_gdi32_GetTextExtentPointA) \
    X(gdi32, GetPixel, shim_gdi32_GetPixel) \
    X(gdi32, CreateDCA, shim_gdi32_CreateDCA) \
    X(gdi32, GdiFlush, shim_gdi32_GdiFlush) \
    X(gdi32, GetDeviceCaps, shim_gdi32_GetDeviceCaps) \
    X(gdi32, CreateBitmap, shim_gdi32_CreateBitmap) \
    X(shell32, Shell_NotifyIconA, shim_shell32_Shell_NotifyIconA) \
    X(shell32, ShellExecuteW, shim_shell32_ShellExecuteW) \
    X(shell32, CommandLineToArgvW, shim_shell32_CommandLineToArgvW) \
    X(shell32, ExtractIconA, shim_shell32_ExtractIconA) \
    X(shell32, DragQueryFileW, shim_shell32_DragQueryFileW) \
    X(shell32, DragQueryFileA, shim_shell32_DragQueryFileA) \
    X(shell32, DragQueryPoint, shim_shell32_DragQueryPoint) \
    X(shell32, DragAcceptFiles, shim_shell32_DragAcceptFiles) \
    X(shell32, DragFinish, shim_shell32_DragFinish) \
    X(ole32, CoInitialize, shim_ole32_CoInitialize) \
    X(ole32, CoUninitialize, shim_ole32_CoUninitialize) \
    X(ole32, OleUninitialize, shim_ole32_OleUninitialize) \
    X(ole32, CoCreateInstance, shim_ole32_CoCreateInstance) \
    X(ole32, StringFromCLSID, shim_ole32_StringFromCLSID) \
    X(ole32, CoTaskMemFree, shim_ole32_CoTaskMemFree) \
    X(ole32, CoRegisterClassObject, shim_ole32_CoRegisterClassObject) \
    X(ole32, CoRevokeClassObject, shim_ole32_CoRevokeClassObject) \
    X(ole32, OleInitialize, shim_ole32_OleInitialize) \
    X(comctl32, CreateToolbarEx, shim_comctl32_CreateToolbarEx) \
    X(netapi32, NetUserEnum, shim_netapi32_NetUserEnum) \
    X(netapi32, NetApiBufferFree, shim_netapi32_NetApiBufferFree) \
    X(winmm, mciSendStringW, shim_winmm_mciSendStringW) \
    X(winmm, mciSendStringA, shim_winmm_mciSendStringA) \
    X(winmm, mciGetDeviceIDA, shim_winmm_mciGetDeviceIDA) \
    X(winmm, PlaySoundW, shim_winmm_PlaySoundW) \
    X(comdlg32, GetSaveFileNameW, shim_comdlg32_GetSaveFileNameW) \
    X(comdlg32, GetOpenFileNameW, shim_comdlg32_GetOpenFileNameW) \
    X(comdlg32, ReplaceTextW, shim_comdlg32_ReplaceTextW) \
    X(comdlg32, FindTextW, shim_comdlg32_FindTextW) \
    X(comdlg32, ChooseFontW, shim_comdlg32_ChooseFontW) \
    X(comdlg32, CommDlgExtendedError, shim_comdlg32_CommDlgExtendedError) \
    X(comdlg32, PrintDlgW, shim_comdlg32_PrintDlgW) \
    X(ws2, inet_ntop, shim_ws2_inet_ntop) \
    X(ucrt, _kbhit, shim__kbhit)                                  \
    X(kernel32, GetThreadContext, shim_GetThreadContext)          \
    X(kernel32, GetThreadPriority, shim_GetThreadPriority)        \
    X(kernel32, SetProcessAffinityMask, shim_SetProcessAffinityMask) \
    X(kernel32, SetThreadContext, shim_SetThreadContext)          \
    X(kernel32, SetThreadPriority, shim_SetThreadPriority)        \
    X(kernel32, SuspendThread, shim_SuspendThread)                \
    X(kernel32, ConvertThreadToFiberEx, shim_ConvertThreadToFiberEx) \
    X(kernel32, CreateFiberEx, shim_CreateFiberEx)                \
    X(kernel32, SwitchToFiber, shim_SwitchToFiber)                \
    X(kernel32, ConvertFiberToThread, shim_ConvertFiberToThread)  \
    X(kernel32, DeleteFiber, shim_DeleteFiber)                    \
    X(ucrt, _stat64, shim__stat64)                                \
    X(ucrt, acos, shim_math_acos)                                 \
    X(ucrt, acosh, shim_math_acosh)                               \
    X(ucrt, asin, shim_math_asin)                                 \
    X(ucrt, asinh, shim_math_asinh)                               \
    X(ucrt, atan, shim_math_atan)                                 \
    X(ucrt, atan2, shim_math_atan2)                               \
    X(ucrt, atanh, shim_math_atanh)                               \
    X(ucrt, cbrt, shim_math_cbrt)                                 \
    X(ucrt, cos, shim_math_cos)                                   \
    X(ucrt, cosh, shim_math_cosh)                                 \
    X(ucrt, erf, shim_math_erf)                                   \
    X(ucrt, erfc, shim_math_erfc)                                 \
    X(ucrt, exp, shim_math_exp)                                   \
    X(ucrt, exp2, shim_math_exp2)                                 \
    X(ucrt, expm1, shim_math_expm1)                               \
    X(ucrt, fdim, shim_math_fdim)                                 \
    X(ucrt, floor, shim_math_floor)                               \
    X(ucrt, fma, shim_math_fma)                                   \
    X(ucrt, fmax, shim_math_fmax)                                 \
    X(ucrt, fmin, shim_math_fmin)                                 \
    X(ucrt, fmod, shim_math_fmod)                                 \
    X(ucrt, frexp, shim_math_frexp)                               \
    X(ucrt, hypot, shim_math_hypot)                               \
    X(ucrt, log, shim_math_log)                                   \
    X(ucrt, log10, shim_math_log10)                               \
    X(ucrt, log1p, shim_math_log1p)                               \
    X(ucrt, log2, shim_math_log2)                                 \
    X(ucrt, logb, shim_math_logb)                                 \
    X(ucrt, modf, shim_math_modf)                                 \
    X(ucrt, nearbyint, shim_math_nearbyint)                       \
    X(ucrt, nextafter, shim_math_nextafter)                       \
    X(ucrt, pow, shim_math_pow)                                   \
    X(ucrt, remainder, shim_math_remainder)                       \
    X(ucrt, round, shim_math_round)                               \
    X(ucrt, sin, shim_math_sin)                                   \
    X(ucrt, sinh, shim_math_sinh)                                 \
    X(ucrt, sqrt, shim_math_sqrt)                                 \
    X(ucrt, tan, shim_math_tan)                                   \
    X(ucrt, tanh, shim_math_tanh)                                 \
    X(ucrt, tgamma, shim_math_tgamma)                             \
    X(ucrt, _j0, shim_math__j0)                                   \
    X(ucrt, _j1, shim_math__j1)                                   \
    X(ucrt, _jn, shim_math__jn)                                   \
    X(ucrt, _y0, shim_math__y0)                                   \
    X(ucrt, _y1, shim_math__y1)                                   \
    X(ucrt, _yn, shim_math__yn) \
/* Ordinal exports.  These entries are also consulted by name lookup, so a \
 * binary that imports an ordinal and one that imports the same function by \
 * name both resolve.  ws2_32's ordinals 1..23 are the classic BSD socket set; \
 * 57/111/112/115/116/151 are the other ordinals Microsoft's curl.exe imports. \
 * Keep this table in sync with the comment at the top of win32_ws2.c. */
#define KIMI_W32_ORDINALS(O)                                      \
    O(ws2, 1, accept, shim_ws2_accept)                             \
    O(ws2, 2, bind, shim_ws2_bind)                                 \
    O(ws2, 3, closesocket, shim_ws2_closesocket)                   \
    O(ws2, 4, connect, shim_ws2_connect)                           \
    O(ws2, 5, getpeername, shim_ws2_getpeername)                   \
    O(ws2, 6, getsockname, shim_ws2_getsockname)                   \
    O(ws2, 7, getsockopt, shim_ws2_getsockopt)                     \
    O(ws2, 8, htonl, shim_ws2_htonl)                               \
    O(ws2, 9, htons, shim_ws2_htons)                               \
    O(ws2, 10, ioctlsocket, shim_ws2_ioctlsocket)                  \
    O(ws2, 11, inet_addr, shim_ws2_inet_addr)                      \
    O(ws2, 12, inet_ntoa, shim_ws2_inet_ntoa)                      \
    O(ws2, 13, listen, shim_ws2_listen)                            \
    O(ws2, 14, ntohl, shim_ws2_ntohl)                              \
    O(ws2, 15, ntohs, shim_ws2_ntohs)                              \
    O(ws2, 16, recv, shim_ws2_recv)                                \
    O(ws2, 17, recvfrom, shim_ws2_recvfrom)                        \
    O(ws2, 18, select, shim_ws2_select)                            \
    O(ws2, 19, send, shim_ws2_send)                                \
    O(ws2, 20, sendto, shim_ws2_sendto)                            \
    O(ws2, 21, setsockopt, shim_ws2_setsockopt)                    \
    O(ws2, 22, shutdown, shim_ws2_shutdown)                        \
    O(ws2, 23, socket, shim_ws2_socket)                            \
    O(ws2, 57, gethostname, shim_ws2_gethostname)                  \
    O(ws2, 51, gethostbyaddr, shim_ws2_gethostbyaddr)              \
    O(ws2, 52, gethostbyname, shim_ws2_gethostbyname)              \
    O(oleaut32, 2, o2, shim_oleaut32_o2) \
    O(oleaut32, 33, o33, shim_oleaut32_o33) \
    O(oleaut32, 34, o34, shim_oleaut32_o34) \
    O(oleaut32, 161, o161, shim_oleaut32_o161) \
    O(oleaut32, 162, o162, shim_oleaut32_o162) \
    O(oleaut32, 163, o163, shim_oleaut32_o163) \
    O(oleaut32, 186, o186, shim_oleaut32_o186) \
    O(oleaut32, 201, o201, shim_oleaut32_o201) \
    O(comctl32, 17, o17, shim_comctl32_o17) \
    O(ws2, 55, getservbyname, shim_ws2_getservbyname)              \
    O(ws2, 56, getservbyport, shim_ws2_getservbyport)              \
    O(ws2, 111, WSAGetLastError, shim_ws2_WSAGetLastError)         \
    O(ws2, 112, WSASetLastError, shim_ws2_WSASetLastError)         \
    O(ws2, 115, WSAStartup, shim_ws2_WSAStartup)                   \
    O(ws2, 116, WSACleanup, shim_ws2_WSACleanup)                   \
    O(ws2, 151, __WSAFDIsSet, shim_ws2___WSAFDIsSet)               \
    /* name-only exports */                                       \
    O(ws2, 0, WSAIoctl, shim_ws2_WSAIoctl)                         \
    O(ws2, 0, WSAEnumNetworkEvents, shim_ws2_WSAEnumNetworkEvents) \
    O(ws2, 0, WSAWaitForMultipleEvents, shim_ws2_WSAWaitForMultipleEvents) \
    O(ws2, 0, WSAResetEvent, shim_ws2_WSAResetEvent)               \
    O(ws2, 0, WSAEventSelect, shim_ws2_WSAEventSelect)             \
    O(ws2, 0, WSACreateEvent, shim_ws2_WSACreateEvent)             \
    O(ws2, 0, WSACloseEvent, shim_ws2_WSACloseEvent)               \
    O(ws2, 0, getaddrinfo, shim_ws2_getaddrinfo)                   \
    O(ws2, 0, freeaddrinfo, shim_ws2_freeaddrinfo)
/* --------------------------------------------------------- prototypes */
/* kernel32 - console and process. */
KIMI_WINAPI w32_handle shim_GetStdHandle(w32_dword n);
KIMI_WINAPI w32_bool shim_WriteFile(w32_handle h, const void *buf, w32_dword len,
                                    w32_dword *written, void *ov);
KIMI_WINAPI w32_bool shim_WriteConsoleA(w32_handle h, const void *buf, w32_dword len,
                                        w32_dword *written, void *reserved);
KIMI_WINAPI w32_bool shim_WriteConsoleW(w32_handle h, const void *buf, w32_dword len,
                                        w32_dword *written, void *reserved);
KIMI_WINAPI w32_bool shim_ReadFile(w32_handle h, void *buf, w32_dword len,
                                   w32_dword *read, void *ov);
KIMI_WINAPI w32_bool shim_ReadConsoleA(w32_handle h, void *buf, w32_dword len,
                                       w32_dword *read, void *reserved);
KIMI_WINAPI void shim_ExitProcess(w32_dword code);
KIMI_WINAPI w32_dword shim_GetLastError(void);
KIMI_WINAPI void shim_SetLastError(w32_dword e);
KIMI_WINAPI w32_dword shim_GetCurrentProcessId(void);
KIMI_WINAPI w32_dword shim_GetCurrentThreadId(void);
KIMI_WINAPI w32_handle shim_GetCurrentProcess(void);
KIMI_WINAPI w32_handle shim_GetCurrentThread(void);
KIMI_WINAPI w32_bool shim_TerminateProcess(w32_handle h, w32_dword code);
KIMI_WINAPI w32_bool shim_SetConsoleCtrlHandler(void *fn, w32_bool add);
KIMI_WINAPI w32_bool shim_FlushFileBuffers(w32_handle h);
KIMI_WINAPI void shim_OutputDebugStringA(const char *s);
KIMI_WINAPI char *shim_GetCommandLineA(void);
KIMI_WINAPI uint16_t *shim_GetCommandLineW(void);
KIMI_WINAPI void shim_GetStartupInfoA(void *si);
KIMI_WINAPI void shim_GetStartupInfoW(void *si);
KIMI_WINAPI w32_bool shim_IsDebuggerPresent(void);
/* kernel32 - files. */
KIMI_WINAPI w32_bool shim_CloseHandle(w32_handle h);
KIMI_WINAPI w32_handle shim_CreateFileA(const char *path, w32_dword access,
                                        w32_dword share, void *sa, w32_dword disp,
                                        w32_dword flags, w32_handle tmpl);
KIMI_WINAPI w32_handle shim_CreateFileW(const uint16_t *path, w32_dword access,
                                        w32_dword share, void *sa, w32_dword disp,
                                        w32_dword flags, w32_handle tmpl);
KIMI_WINAPI w32_dword shim_SetFilePointer(w32_handle h, w32_long dist, w32_long *high,
                                          w32_dword method);
KIMI_WINAPI w32_bool shim_SetFilePointerEx(w32_handle h, int64_t dist, int64_t *newpos,
                                           w32_dword method);
KIMI_WINAPI w32_dword shim_GetFileSize(w32_handle h, w32_dword *high);
KIMI_WINAPI w32_bool shim_GetFileSizeEx(w32_handle h, int64_t *size);
KIMI_WINAPI w32_dword shim_GetFileType(w32_handle h);
KIMI_WINAPI w32_bool shim_SetEndOfFile(w32_handle h);
KIMI_WINAPI w32_bool shim_DeleteFileA(const char *path);
KIMI_WINAPI w32_bool shim_DeleteFileW(const uint16_t *path);
KIMI_WINAPI w32_bool shim_MoveFileA(const char *from, const char *to);
KIMI_WINAPI w32_bool shim_CopyFileA(const char *from, const char *to, w32_bool fail_if_exists);
KIMI_WINAPI w32_bool shim_CreateDirectoryA(const char *path, void *sa);
KIMI_WINAPI w32_bool shim_RemoveDirectoryA(const char *path);
KIMI_WINAPI w32_dword shim_GetCurrentDirectoryA(w32_dword cap, char *buf);
KIMI_WINAPI w32_bool shim_SetCurrentDirectoryA(const char *path);
KIMI_WINAPI w32_dword shim_GetFileAttributesA(const char *path);
KIMI_WINAPI w32_dword shim_GetFullPathNameA(const char *path, w32_dword cap, char *buf, char **file_part);
KIMI_WINAPI w32_bool shim_SetStdHandle(w32_dword which, w32_handle h);
KIMI_WINAPI w32_bool shim_GetConsoleScreenBufferInfo(w32_handle h, void *info);
KIMI_WINAPI w32_dword shim_SearchPathW(const uint16_t *path, const uint16_t *file,
                                       const uint16_t *ext, w32_dword cap,
                                       uint16_t *buf, uint16_t **file_part);
KIMI_WINAPI w32_handle shim_FindFirstFileW(const uint16_t *pattern, void *data);
KIMI_WINAPI w32_bool shim_FindNextFileW(w32_handle h, void *data);
KIMI_WINAPI w32_bool shim_FindClose(w32_handle h);
KIMI_WINAPI w32_bool shim_GetFileTime(w32_handle h, void *creation, void *access,
                                      void *write_time);
KIMI_WINAPI w32_dword shim_GetFullPathNameW(const uint16_t *path, w32_dword cap,
                                            uint16_t *buf, uint16_t **file_part);
KIMI_WINAPI w32_bool shim_VirtualProtect(void *addr, w32_size size, w32_dword prot, w32_dword *old);
KIMI_WINAPI w32_size shim_VirtualQuery(const void *addr, void *info, w32_size len);
KIMI_WINAPI w32_bool shim_IsDBCSLeadByteEx(w32_dword cp, uint8_t ch);
KIMI_WINAPI w32_dword shim_lstrlenA(const char *s);
KIMI_WINAPI w32_dword shim_lstrlenW(const uint16_t *s);
KIMI_WINAPI char *shim_lstrcpyA(char *dst, const char *src);
KIMI_WINAPI int32_t shim_lstrcmpA(const char *a, const char *b);
KIMI_WINAPI int32_t shim_lstrcmpiA(const char *a, const char *b);
KIMI_WINAPI w32_bool shim_GetConsoleMode(w32_handle h, w32_dword *mode);
KIMI_WINAPI w32_bool shim_SetConsoleMode(w32_handle h, w32_dword mode);
KIMI_WINAPI w32_dword shim_GetConsoleOutputCP(void);
KIMI_WINAPI w32_bool shim_SetConsoleOutputCP(w32_dword cp);
/* kernel32 - modules and memory. */
KIMI_WINAPI w32_handle shim_GetModuleHandleA(const char *name);
KIMI_WINAPI w32_handle shim_GetModuleHandleW(const uint16_t *name);
KIMI_WINAPI w32_dword shim_GetModuleFileNameA(w32_handle mod, char *buf, w32_dword cap);
KIMI_WINAPI void *shim_GetProcAddress(w32_handle mod, const char *name);
KIMI_WINAPI w32_handle shim_LoadLibraryA(const char *name);
KIMI_WINAPI w32_bool shim_FreeLibrary(w32_handle mod);
KIMI_WINAPI void *shim_VirtualAlloc(void *addr, w32_size size, w32_dword type, w32_dword prot);
KIMI_WINAPI w32_bool shim_VirtualFree(void *addr, w32_size size, w32_dword type);
KIMI_WINAPI w32_handle shim_HeapCreate(w32_dword flags, w32_size initial, w32_size max);
KIMI_WINAPI w32_bool shim_HeapDestroy(w32_handle heap);
KIMI_WINAPI void *shim_HeapAlloc(w32_handle heap, w32_dword flags, w32_size size);
KIMI_WINAPI w32_bool shim_HeapFree(w32_handle heap, w32_dword flags, void *ptr);
KIMI_WINAPI void *shim_HeapReAlloc(w32_handle heap, w32_dword flags, void *ptr, w32_size size);
KIMI_WINAPI w32_size shim_HeapSize(w32_handle heap, w32_dword flags, const void *ptr);
KIMI_WINAPI w32_handle shim_GetProcessHeap(void);
/* kernel32 - time. */
KIMI_WINAPI void shim_GetSystemTimeAsFileTime(void *ft);
KIMI_WINAPI void shim_GetSystemTime(void *st);
KIMI_WINAPI void shim_GetLocalTime(void *st);
KIMI_WINAPI w32_dword shim_GetTickCount(void);
KIMI_WINAPI uint64_t shim_GetTickCount64(void);
KIMI_WINAPI w32_bool shim_QueryPerformanceCounter(int64_t *out);
KIMI_WINAPI w32_bool shim_QueryPerformanceFrequency(int64_t *out);
KIMI_WINAPI void shim_Sleep(w32_dword ms);
/* kernel32 - environment and system information. */
KIMI_WINAPI w32_dword shim_GetEnvironmentVariableA(const char *name, char *buf, w32_dword cap);
KIMI_WINAPI char *shim_GetEnvironmentStrings(void);
KIMI_WINAPI uint16_t *shim_GetEnvironmentStringsW(void);
KIMI_WINAPI w32_bool shim_FreeEnvironmentStringsA(char *block);
KIMI_WINAPI w32_bool shim_FreeEnvironmentStringsW(uint16_t *block);
KIMI_WINAPI w32_dword shim_GetACP(void);
KIMI_WINAPI w32_dword shim_GetOEMCP(void);
KIMI_WINAPI w32_bool shim_GetCPInfo(w32_dword cp, void *info);
KIMI_WINAPI w32_bool shim_IsProcessorFeaturePresent(w32_dword feature);
KIMI_WINAPI void shim_GetSystemInfo(void *si);
KIMI_WINAPI w32_bool shim_GetVersionExA(void *vi);
KIMI_WINAPI w32_dword shim_GetVersion(void);
KIMI_WINAPI int32_t shim_MultiByteToWideChar(w32_dword cp, w32_dword flags, const char *in,
                                             int32_t in_len, uint16_t *out, int32_t out_cap);
KIMI_WINAPI int32_t shim_WideCharToMultiByte(w32_dword cp, w32_dword flags, const uint16_t *in,
                                             int32_t in_len, char *out, int32_t out_cap,
                                             const char *def_char, void *used_def);
/* kernel32 - synchronisation. */
KIMI_WINAPI void shim_InitializeCriticalSection(void *cs);
KIMI_WINAPI w32_bool shim_InitializeCriticalSectionAndSpinCount(void *cs, w32_dword spin);
KIMI_WINAPI void shim_EnterCriticalSection(void *cs);
KIMI_WINAPI void shim_LeaveCriticalSection(void *cs);
KIMI_WINAPI void shim_DeleteCriticalSection(void *cs);
KIMI_WINAPI w32_bool shim_TryEnterCriticalSection(void *cs);
KIMI_WINAPI w32_long shim_InterlockedIncrement(w32_long *p);
KIMI_WINAPI w32_long shim_InterlockedDecrement(w32_long *p);
KIMI_WINAPI w32_long shim_InterlockedExchange(w32_long *p, w32_long v);
KIMI_WINAPI w32_long shim_InterlockedExchangeAdd(w32_long *p, w32_long v);
KIMI_WINAPI w32_long shim_InterlockedCompareExchange(w32_long *p, w32_long v, w32_long cmp);
KIMI_WINAPI void *shim_EncodePointer(void *p);
KIMI_WINAPI void *shim_DecodePointer(void *p);
KIMI_WINAPI w32_dword shim_TlsAlloc(void);
KIMI_WINAPI w32_bool shim_TlsFree(w32_dword idx);
KIMI_WINAPI void *shim_TlsGetValue(w32_dword idx);
KIMI_WINAPI w32_bool shim_TlsSetValue(w32_dword idx, void *val);
KIMI_WINAPI void *shim_SetUnhandledExceptionFilter(void *fn);
KIMI_WINAPI w32_long shim_UnhandledExceptionFilter(void *info);
KIMI_WINAPI void shim_RaiseException(w32_dword code, w32_dword flags, w32_dword nargs, const void *args);
/* msvcrt - formatted output (fixed arity part). */
KIMI_WINAPI int32_t shim_vprintf(const char *fmt, char *va);
KIMI_WINAPI int32_t shim_vfprintf(w32_ptr stream, const char *fmt, char *va);
KIMI_WINAPI int32_t shim_vsprintf(char *buf, const char *fmt, char *va);
KIMI_WINAPI int32_t shim_vsnprintf(char *buf, w32_size cap, const char *fmt, char *va);
KIMI_WINAPI int32_t shim__vsnprintf(char *buf, w32_size cap, const char *fmt, char *va);
KIMI_WINAPI int32_t shim___stdio_common_vfprintf(uint64_t options, w32_ptr stream,
                                                 const char *fmt, void *locale, char *va);
KIMI_WINAPI int32_t shim___stdio_common_vsprintf(uint64_t options, char *buf, w32_size cap,
                                                 const char *fmt, void *locale, char *va);
KIMI_WINAPI w32_ptr shim___acrt_iob_func(w32_dword idx);
KIMI_WINAPI w32_ptr shim___iob_func(void);
/* Variadic entry points: assembly stubs (kimi_stub_*) forwarding to these.
 * The stubs are defined in win32_printf.c as naked ms_abi trampolines that
 * spill rcx..r9 and tail-jump into the kimi_do_* implementations. */
int32_t kimi_do_printf(char *args);
int32_t kimi_do_fprintf(char *args);
int32_t kimi_do_sprintf(char *args);
int32_t kimi_do_snprintf(char *args);
int32_t kimi_do__snprintf(char *args);
void kimi_stub_printf(void);
void kimi_stub_fprintf(void);
void kimi_stub_sprintf(void);
void kimi_stub_snprintf(void);
void kimi_stub__snprintf(void);
/* msvcrt - streams and files. */
KIMI_WINAPI int32_t shim_puts(const char *s);
KIMI_WINAPI int32_t shim_fputs(const char *s, w32_ptr stream);
KIMI_WINAPI int32_t shim_fputc(int32_t ch, w32_ptr stream);
KIMI_WINAPI int32_t shim_putchar(int32_t ch);
KIMI_WINAPI int32_t shim_fgetc(w32_ptr stream);
KIMI_WINAPI int32_t shim_getchar(void);
KIMI_WINAPI int32_t shim_ungetc(int32_t ch, w32_ptr stream);
KIMI_WINAPI w32_size shim_fwrite(const void *buf, w32_size esize, w32_size count, w32_ptr stream);
KIMI_WINAPI w32_size shim_fread(void *buf, w32_size esize, w32_size count, w32_ptr stream);
KIMI_WINAPI int32_t shim_fflush(w32_ptr stream);
KIMI_WINAPI w32_ptr shim_fopen(const char *path, const char *mode);
KIMI_WINAPI int32_t shim_fclose(w32_ptr stream);
KIMI_WINAPI int32_t shim_fseek(w32_ptr stream, w32_long off, int32_t whence);
KIMI_WINAPI w32_long shim_ftell(w32_ptr stream);
KIMI_WINAPI int32_t shim__fseeki64(w32_ptr stream, int64_t off, int32_t whence);
KIMI_WINAPI int64_t shim__ftelli64(w32_ptr stream);
KIMI_WINAPI void shim_rewind(w32_ptr stream);
KIMI_WINAPI w32_bool shim_feof(w32_ptr stream);
KIMI_WINAPI w32_bool shim_ferror(w32_ptr stream);
KIMI_WINAPI void shim_clearerr(w32_ptr stream);
KIMI_WINAPI int32_t shim_setvbuf(w32_ptr stream, char *buf, int32_t mode, w32_size size);
KIMI_WINAPI void shim_setbuf(w32_ptr stream, char *buf);
KIMI_WINAPI int32_t shim__fileno(w32_ptr stream);
KIMI_WINAPI int32_t shim__setmode(int32_t fd, int32_t mode);
KIMI_WINAPI int32_t shim__isatty(int32_t fd);
KIMI_WINAPI w32_intptr shim__get_osfhandle(int32_t fd);
KIMI_WINAPI int32_t shim__commit(int32_t fd);
KIMI_WINAPI int32_t shim_remove(const char *path);
KIMI_WINAPI int32_t shim_rename(const char *from, const char *to);
KIMI_WINAPI char *shim_tmpnam(char *buf);
KIMI_WINAPI void shim_perror(const char *s);
/* msvcrt - CRT startup and runtime. */
KIMI_WINAPI int32_t shim___getmainargs(int32_t *argc, char ***argv, char ***envp,
                                       int32_t wildcard, void *startinfo);
KIMI_WINAPI int32_t shim___wgetmainargs(int32_t *argc, uint16_t ***argv, uint16_t ***envp,
                                        int32_t wildcard, void *startinfo);
KIMI_WINAPI void shim__initterm(void *start, void *end);
KIMI_WINAPI int32_t shim__initterm_e(void *start, void *end);
KIMI_WINAPI void shim__cexit(void);
KIMI_WINAPI void shim__exit(int32_t code);
KIMI_WINAPI void shim_exit(int32_t code);
KIMI_WINAPI void *shim__onexit(void *fn);
KIMI_WINAPI int32_t shim_atexit(void *fn);
KIMI_WINAPI void shim_abort(void);
KIMI_WINAPI void shim___set_app_type(int32_t type);
KIMI_WINAPI void shim__set_app_type(int32_t type);
KIMI_WINAPI void shim___setusermatherr(void *fn);
KIMI_WINAPI int32_t shim__configthreadlocale(int32_t type);
KIMI_WINAPI int32_t shim__set_fmode(int32_t mode);
KIMI_WINAPI int32_t shim__get_fmode(int32_t *mode);
KIMI_WINAPI int32_t *shim___p__fmode(void);
KIMI_WINAPI int32_t *shim___p__commode(void);
KIMI_WINAPI void shim__amsg_exit(int32_t code);
KIMI_WINAPI w32_dword shim__controlfp(w32_dword newval, w32_dword mask);
KIMI_WINAPI int32_t shim__controlfp_s(w32_dword *current, w32_dword newval, w32_dword mask);
KIMI_WINAPI int32_t shim___control87_2(w32_dword newval, w32_dword mask,
                                       w32_dword *x87, w32_dword *sse2);
KIMI_WINAPI int32_t *shim__errno(void);
KIMI_WINAPI int32_t *shim___p___argc(void);
KIMI_WINAPI char ***shim___p___argv(void);
KIMI_WINAPI uint16_t ***shim___p___wargv(void);
KIMI_WINAPI char **shim__get_initial_narrow_environment(void);
KIMI_WINAPI int32_t shim__get_initial_wide_environment(void);
KIMI_WINAPI int32_t shim__configure_narrow_argv(int32_t mode);
KIMI_WINAPI int32_t shim__initialize_narrow_environment(void);
KIMI_WINAPI int32_t shim__register_onexit_function(void *table, void *fn);
KIMI_WINAPI int32_t shim__crt_atexit(void *fn);
KIMI_WINAPI int32_t shim__crt_at_quick_exit(void *fn);
/* msvcrt - heap, strings, time, misc. */
KIMI_WINAPI void *shim_malloc(w32_size size);
KIMI_WINAPI void *shim_calloc(w32_size count, w32_size size);
KIMI_WINAPI void *shim_realloc(void *ptr, w32_size size);
KIMI_WINAPI void shim_free(void *ptr);
KIMI_WINAPI void *shim__aligned_malloc(w32_size size, w32_size align);
KIMI_WINAPI void shim__aligned_free(void *ptr);
KIMI_WINAPI char *shim_getenv(const char *name);
KIMI_WINAPI int32_t shim__putenv(const char *kv);
KIMI_WINAPI char *shim__strdup(const char *s);
KIMI_WINAPI int64_t shim_time(int64_t *out);
KIMI_WINAPI int64_t shim__time64(int64_t *out);
KIMI_WINAPI w32_long shim_clock(void);
KIMI_WINAPI int32_t shim__getpid(void);
KIMI_WINAPI void shim__sleep(w32_dword seconds);
KIMI_WINAPI w32_intptr shim__beginthreadex(void *sa, w32_dword stack, void *start,
                                           void *arg, w32_dword flags, w32_dword *tid);
KIMI_WINAPI void shim__endthreadex(w32_dword code);
KIMI_WINAPI w32_intptr shim__beginthread(void *start, w32_dword stack, void *arg);
KIMI_WINAPI void shim__endthread(void);
/* msvcrt - locale, locks, data symbols, string helpers. */
extern int32_t kimi_w32_fmode;
extern int32_t kimi_w32_commode;
extern char ***kimi_w32_initenv;
KIMI_WINAPI void *shim_localeconv(void);
KIMI_WINAPI w32_dword shim____lc_codepage_func(void);
KIMI_WINAPI w32_dword shim____mb_cur_max_func(void);
KIMI_WINAPI void shim__lock(void *p);
KIMI_WINAPI void shim__unlock(void *p);
KIMI_WINAPI w32_long shim_signal(w32_dword sig, void *handler);
KIMI_WINAPI w32_long shim_raise(w32_dword sig);
KIMI_WINAPI w32_long shim___C_specific_handler(void *info, w32_dword code, void *est, void *ctx);
KIMI_WINAPI w32_long shim___CxxFrameHandler3(void *info, w32_dword code, void *est, void *ctx);
KIMI_WINAPI void *shim_memcpy(void *dst, const void *src, w32_size n);
KIMI_WINAPI void *shim_memmove(void *dst, const void *src, w32_size n);
KIMI_WINAPI void *shim_memset(void *dst, int32_t v, w32_size n);
KIMI_WINAPI int32_t shim_memcmp(const void *a, const void *b, w32_size n);
KIMI_WINAPI w32_size shim_strlen(const char *s);
KIMI_WINAPI w32_size shim_wcslen(const uint16_t *s);
KIMI_WINAPI int32_t shim_strcmp(const char *a, const char *b);
KIMI_WINAPI int32_t shim_strncmp(const char *a, const char *b, w32_size n);
KIMI_WINAPI char *shim_strcpy(char *dst, const char *src);
KIMI_WINAPI char *shim_strncpy(char *dst, const char *src, w32_size n);
KIMI_WINAPI char *shim_strcat(char *dst, const char *src);
KIMI_WINAPI char *shim_strchr(const char *s, int32_t ch);
KIMI_WINAPI char *shim_strrchr(const char *s, int32_t ch);
KIMI_WINAPI char *shim_strstr(const char *hay, const char *needle);
KIMI_WINAPI char *shim_strdup(const char *s);
KIMI_WINAPI char *shim_strerror(int32_t err);
KIMI_WINAPI int32_t shim_atoi(const char *s);
KIMI_WINAPI w32_long shim_atol(const char *s);
KIMI_WINAPI int64_t shim__atoi64(const char *s);
KIMI_WINAPI double shim_atof(const char *s);
KIMI_WINAPI int32_t shim_toupper(int32_t ch);
KIMI_WINAPI int32_t shim_tolower(int32_t ch);
/* ws2 - Winsock 2 on top of the host's BSD sockets. */
KIMI_WINAPI int32_t shim_ws2_WSAStartup(w32_word requested, void *data);
KIMI_WINAPI int32_t shim_ws2_WSACleanup(void);
KIMI_WINAPI int32_t shim_ws2_WSAGetLastError(void);
KIMI_WINAPI void shim_ws2_WSASetLastError(int32_t err);
KIMI_WINAPI w32_handle shim_ws2_socket(int32_t af, int32_t type, int32_t proto);
KIMI_WINAPI int32_t shim_ws2_bind(w32_handle s, const void *addr, int32_t len);
KIMI_WINAPI int32_t shim_ws2_connect(w32_handle s, const void *addr, int32_t len);
KIMI_WINAPI int32_t shim_ws2_listen(w32_handle s, int32_t backlog);
KIMI_WINAPI w32_handle shim_ws2_accept(w32_handle s, void *addr, int32_t *len);
KIMI_WINAPI int32_t shim_ws2_send(w32_handle s, const void *buf, int32_t len, int32_t flags);
KIMI_WINAPI int32_t shim_ws2_recv(w32_handle s, void *buf, int32_t len, int32_t flags);
KIMI_WINAPI int32_t shim_ws2_sendto(w32_handle s, const void *buf, int32_t len,
                                    int32_t flags, const void *to, int32_t tolen);
KIMI_WINAPI int32_t shim_ws2_recvfrom(w32_handle s, void *buf, int32_t len,
                                      int32_t flags, void *from, int32_t *fromlen);
KIMI_WINAPI int32_t shim_ws2_shutdown(w32_handle s, int32_t how);
KIMI_WINAPI int32_t shim_ws2_closesocket(w32_handle s);
KIMI_WINAPI int32_t shim_ws2_getsockname(w32_handle s, void *addr, int32_t *len);
KIMI_WINAPI int32_t shim_ws2_getpeername(w32_handle s, void *addr, int32_t *len);
KIMI_WINAPI int32_t shim_ws2_getsockopt(w32_handle s, int32_t level, int32_t opt,
                                        void *val, int32_t *len);
KIMI_WINAPI int32_t shim_ws2_setsockopt(w32_handle s, int32_t level, int32_t opt,
                                        const void *val, int32_t len);
KIMI_WINAPI int32_t shim_ws2_ioctlsocket(w32_handle s, int32_t cmd, w32_ulong *argp);
KIMI_WINAPI int32_t shim_ws2_select(int32_t nfds, void *readfds, void *writefds,
                                    void *exceptfds, const void *timeout);
KIMI_WINAPI int32_t shim_ws2_gethostname(char *name, int32_t len);
KIMI_WINAPI w32_word shim_ws2_htons(w32_word v);
KIMI_WINAPI w32_word shim_ws2_ntohs(w32_word v);
KIMI_WINAPI w32_ulong shim_ws2_htonl(w32_ulong v);
KIMI_WINAPI w32_ulong shim_ws2_ntohl(w32_ulong v);
KIMI_WINAPI w32_ulong shim_ws2_inet_addr(const char *cp);
KIMI_WINAPI char *shim_ws2_inet_ntoa(w32_ulong in);
KIMI_WINAPI int32_t shim_ws2_getaddrinfo(const char *node, const char *service,
                                         const void *hints, void **res);
KIMI_WINAPI void shim_ws2_freeaddrinfo(void *res);
KIMI_WINAPI w32_handle shim_ws2_WSACreateEvent(void);
KIMI_WINAPI w32_bool shim_ws2_WSACloseEvent(w32_handle ev);
KIMI_WINAPI w32_bool shim_ws2_WSAResetEvent(w32_handle ev);
KIMI_WINAPI int32_t shim_ws2_WSAEventSelect(w32_handle s, w32_handle ev, int32_t mask);
KIMI_WINAPI int32_t shim_ws2_WSAEnumNetworkEvents(w32_handle s, w32_handle ev, void *ne);
KIMI_WINAPI w32_dword shim_ws2_WSAWaitForMultipleEvents(w32_dword count,
                                                        const w32_handle *events,
                                                        w32_bool wait_all,
                                                        w32_dword timeout,
                                                        w32_bool alertable);
KIMI_WINAPI int32_t shim_ws2_WSAIoctl(w32_handle s, w32_dword code, void *inbuf,
                                      w32_dword inlen, void *outbuf, w32_dword outlen,
                                      w32_dword *bytes, void *ov, void *cb);
KIMI_WINAPI w32_bool shim_ws2___WSAFDIsSet(w32_handle s, void *set);
/* ---- waits, threads, locks (win32_sync.c) ---- */
KIMI_WINAPI w32_dword shim_WaitForSingleObject(w32_handle h, w32_dword ms);
KIMI_WINAPI w32_dword shim_WaitForSingleObjectEx(w32_handle h, w32_dword ms, w32_bool alertable);
KIMI_WINAPI w32_dword shim_WaitForMultipleObjects(w32_dword count, const w32_handle *handles,
                                                   w32_bool wait_all, w32_dword ms);
KIMI_WINAPI w32_dword shim_SleepEx(w32_dword ms, w32_bool alertable);
KIMI_WINAPI w32_handle shim_CreateEventA(void *sa, w32_bool manual, w32_bool initial,
                                         const char *name);
KIMI_WINAPI w32_handle shim_CreateEventW(void *sa, w32_bool manual, w32_bool initial,
                                         const uint16_t *name);
KIMI_WINAPI w32_bool shim_SetEvent(w32_handle h);
KIMI_WINAPI w32_bool shim_ResetEvent(w32_handle h);
KIMI_WINAPI void shim_InitializeCriticalSection(void *cs);
KIMI_WINAPI w32_bool shim_InitializeCriticalSectionEx(void *cs, w32_dword spin, w32_dword flags);
KIMI_WINAPI w32_bool shim_InitializeCriticalSectionAndSpinCount(void *cs, w32_dword spin);
KIMI_WINAPI void shim_EnterCriticalSection(void *cs);
KIMI_WINAPI void shim_LeaveCriticalSection(void *cs);
KIMI_WINAPI w32_bool shim_TryEnterCriticalSection(void *cs);
KIMI_WINAPI void shim_DeleteCriticalSection(void *cs);
KIMI_WINAPI void shim_InitializeSRWLock(void *lock);
KIMI_WINAPI void shim_AcquireSRWLockExclusive(void *lock);
KIMI_WINAPI void shim_ReleaseSRWLockExclusive(void *lock);
KIMI_WINAPI w32_bool shim_TryAcquireSRWLockExclusive(void *lock);
KIMI_WINAPI void shim_AcquireSRWLockShared(void *lock);
KIMI_WINAPI void shim_ReleaseSRWLockShared(void *lock);
KIMI_WINAPI w32_bool shim_TryAcquireSRWLockShared(void *lock);
KIMI_WINAPI void shim_InitializeConditionVariable(void *cv);
KIMI_WINAPI w32_bool shim_SleepConditionVariableCS(void *cv, void *cs, w32_dword ms);
KIMI_WINAPI w32_bool shim_SleepConditionVariableSRW(void *cv, void *lock, w32_dword ms,
                                                    w32_dword flags);
KIMI_WINAPI void shim_WakeConditionVariable(void *cv);
KIMI_WINAPI void shim_WakeAllConditionVariable(void *cv);
KIMI_WINAPI w32_handle shim_CreateThread(void *sa, w32_size stack, void *start, void *param,
                                         w32_dword flags, w32_dword *tid);
KIMI_WINAPI void shim_ExitThread(w32_dword code);
KIMI_WINAPI w32_bool shim_GetExitCodeThread(w32_handle h, w32_dword *code);
KIMI_WINAPI w32_bool shim_DuplicateHandle(w32_handle src_process, w32_handle src,
                                          w32_handle dst_process, w32_handle *dst,
                                          w32_dword access, w32_bool inherit, w32_dword options);
KIMI_WINAPI w32_handle shim_CreateToolhelp32Snapshot(w32_dword flags, w32_dword pid);
KIMI_WINAPI w32_bool shim_Module32FirstW(w32_handle snap, void *entry);
KIMI_WINAPI w32_bool shim_Module32NextW(w32_handle snap, void *entry);
KIMI_WINAPI w32_bool shim_Process32FirstW(w32_handle snap, void *entry);
KIMI_WINAPI w32_bool shim_Process32NextW(w32_handle snap, void *entry);
/* ---- extended kernel32 (win32_kernel32_ext.c) ---- */
KIMI_WINAPI void *shim_LocalAlloc(w32_dword flags, w32_size size);
KIMI_WINAPI w32_bool shim_LocalFree(void *p);
KIMI_WINAPI void *shim_LocalReAlloc(void *p, w32_dword flags, w32_size size);
KIMI_WINAPI w32_size shim_LocalSize(void *p);
KIMI_WINAPI w32_size shim_LocalCompact(w32_dword min_free, w32_dword *num_free);
KIMI_WINAPI w32_dword shim_FormatMessageA(w32_dword flags, const void *source, w32_dword msg_id,
                                          w32_dword lang, char *buffer, w32_dword size,
                                          void *args);
KIMI_WINAPI w32_bool shim_SetFileTime(w32_handle h, const void *creation, const void *access,
                                      const void *write);
KIMI_WINAPI w32_bool shim_SystemTimeToFileTime(const void *st, void *ft);
KIMI_WINAPI w32_bool shim_MoveFileExW(const uint16_t *from, const uint16_t *to, w32_dword flags);
KIMI_WINAPI w32_handle shim_LoadLibraryExA(const char *name, void *file, w32_dword flags);
KIMI_WINAPI w32_handle shim_LoadLibraryExW(const uint16_t *name, void *file, w32_dword flags);
KIMI_WINAPI w32_handle shim_LoadLibraryW(const uint16_t *name);
KIMI_WINAPI w32_bool shim_GetModuleHandleExA(w32_dword flags, const char *name, void *out);
KIMI_WINAPI w32_bool shim_GetModuleHandleExW(w32_dword flags, const uint16_t *name, void *out);
KIMI_WINAPI w32_bool shim_PeekNamedPipe(w32_handle h, void *buffer, w32_dword size,
                                        w32_dword *read, w32_dword *available, w32_dword *left);
KIMI_WINAPI w32_dword shim_IdnToAscii(w32_dword flags, const uint16_t *name, int32_t len,
                                      uint16_t *out, int32_t cap);
KIMI_WINAPI w32_dword shim_IdnToUnicode(w32_dword flags, const uint16_t *name, int32_t len,
                                        uint16_t *out, int32_t cap);
KIMI_WINAPI uint64_t shim_VerSetConditionMask(uint64_t mask, w32_dword type, uint8_t cond);
KIMI_WINAPI w32_bool shim_VerifyVersionInfoW(void *info, w32_dword type, uint64_t mask);
KIMI_WINAPI void shim_InitializeSListHead(void *head);
KIMI_WINAPI void shim_RtlCaptureContext(void *ctx);
KIMI_WINAPI void *shim_RtlLookupFunctionEntry(uint64_t pc, uint64_t *image_base,
                                              void *history_table);
KIMI_WINAPI void *shim_RtlVirtualUnwind(w32_dword handler_type, uint64_t image_base, uint64_t pc,
                                        const void *function_entry, void *ctx, void **handler_data,
                                        uint64_t *establisher_frame, void *context_pointers);
KIMI_WINAPI void shim_RtlUnwindEx(void *target_frame, void *target_ip, void *exception_record,
                                  void *return_value, void *context_record, void *history_table);
/* ---- UCRT breadth (win32_ucrt.c) ---- */
KIMI_WINAPI w32_size shim_strspn(const char *s, const char *accept);
KIMI_WINAPI w32_size shim_strcspn(const char *s, const char *reject);
KIMI_WINAPI char *shim_strpbrk(const char *s, const char *accept);
KIMI_WINAPI int32_t shim__stricmp(const char *a, const char *b);
KIMI_WINAPI int32_t shim_wcsncmp(const uint16_t *a, const uint16_t *b, w32_size n);
KIMI_WINAPI int32_t shim_wcscmp(const uint16_t *a, const uint16_t *b);
KIMI_WINAPI int32_t shim_wcsncpy_s(uint16_t *dst, w32_size dstsz, const uint16_t *src,
                                   w32_size count);
KIMI_WINAPI int32_t shim_wcscpy_s(uint16_t *dst, w32_size dstsz, const uint16_t *src);
KIMI_WINAPI int32_t shim_strcpy_s(char *dst, w32_size dstsz, const char *src);
KIMI_WINAPI int32_t shim_strncpy_s(char *dst, w32_size dstsz, const char *src, w32_size count);
KIMI_WINAPI int32_t shim_strerror_s(char *buf, w32_size size, int32_t err);
KIMI_WINAPI kimi_invalid_param_handler shim__set_invalid_parameter_handler(
    kimi_invalid_param_handler handler);
KIMI_WINAPI kimi_invalid_param_handler shim__get_invalid_parameter_handler(void);
KIMI_WINAPI int32_t shim__initialize_onexit_table(void *table);
KIMI_WINAPI int32_t shim__register_onexit_function(void *table, void *fn);
KIMI_WINAPI int32_t shim__execute_onexit_table(void *table);
KIMI_WINAPI int32_t shim__register_thread_local_exe_atexit_callback(void *cb);
KIMI_WINAPI int32_t shim__seh_filter_exe(unsigned code, void *info);
KIMI_WINAPI void shim_terminate(void);
KIMI_WINAPI void shim__c_exit(void);
KIMI_WINAPI int32_t shim__set_new_mode(int mode);
KIMI_WINAPI int32_t shim__configure_wide_argv(int32_t mode);
KIMI_WINAPI int32_t shim__initialize_wide_environment(void);
KIMI_WINAPI int32_t shim__get_initial_wide_environment(void);
KIMI_WINAPI int32_t shim__read(int32_t fd, void *buf, w32_dword count);
KIMI_WINAPI int32_t shim__write(int32_t fd, const void *buf, w32_dword count);
KIMI_WINAPI int32_t shim__close(int32_t fd);
KIMI_WINAPI int64_t shim__lseeki64(int32_t fd, int64_t off, int32_t whence);
KIMI_WINAPI int shim__fstat64(int32_t fd, void *out);
KIMI_WINAPI int shim__wstat64(const uint16_t *path, void *out);
KIMI_WINAPI int32_t shim__unlink(const char *path);
KIMI_WINAPI int32_t shim__mkdir(const char *path);
KIMI_WINAPI char *shim__fullpath(char *abs, const char *rel, w32_size max);
KIMI_WINAPI char *shim_fgets(char *buf, int32_t size, void *stream);
KIMI_WINAPI int32_t shim_getc(void *stream);
KIMI_WINAPI int32_t shim__getch(void);
KIMI_WINAPI void *shim__fdopen(int32_t fd, const char *mode);
KIMI_WINAPI int shim__wsopen_s(int *pfh, const uint16_t *path, int oflag, int shflag, int pmode);
KIMI_WINAPI void *shim__wfsopen(const uint16_t *path, const uint16_t *mode, int shflag);
KIMI_WINAPI int shim__wfreopen_s(void *pfile, const uint16_t *path, const uint16_t *mode,
                                 void *stream);
KIMI_WINAPI int shim__localtime64_s(void *out, const int64_t *when);
KIMI_WINAPI int shim__gmtime64_s(void *out, const int64_t *when);
KIMI_WINAPI w32_size shim_strftime(char *buf, w32_size size, const char *fmt, const void *tmv);
KIMI_WINAPI char *shim_setlocale(int category, const char *locale);
KIMI_WINAPI void shim_qsort(void *base, w32_size n, w32_size width,
                            int (KIMI_WINAPI *cmp)(const void *, const void *));
KIMI_WINAPI void *shim_bsearch(const void *key, const void *base, w32_size n, w32_size width,
                               int (KIMI_WINAPI *cmp)(const void *, const void *));
/* ---- bcrypt ---- */
KIMI_WINAPI w32_bool shim_CryptAcquireContextW(void **prov, const uint16_t *container,
                                               const uint16_t *provider, w32_dword type,
                                               w32_dword flags);
KIMI_WINAPI w32_bool shim_CryptAcquireContextA(void **prov, const char *container,
                                               const char *provider, w32_dword type,
                                               w32_dword flags);
KIMI_WINAPI w32_bool shim_CryptReleaseContext(void *prov, w32_dword flags);
KIMI_WINAPI w32_bool shim_CryptGenRandom(void *prov, w32_dword length, uint8_t *buffer);
KIMI_WINAPI int32_t shim_BCryptGenRandom(void *algorithm, uint8_t *buffer, uint32_t length,
                                         uint32_t flags);
/* ---- CRT breadth (win32_crt_string.c / win32_crt_format.c) ---- */
KIMI_WINAPI uint16_t *shim_wcschr(const uint16_t *s, int32_t ch);
KIMI_WINAPI uint16_t *shim_wcsrchr(const uint16_t *s, int32_t ch);
KIMI_WINAPI uint16_t *shim_wcspbrk(const uint16_t *s, const uint16_t *set);
KIMI_WINAPI uint16_t *shim_wcsstr(const uint16_t *hay, const uint16_t *needle);
KIMI_WINAPI uint16_t *shim_wcstok(uint16_t *str, const uint16_t *delim);
KIMI_WINAPI w32_size shim_wcsspn(const uint16_t *s, const uint16_t *set);
KIMI_WINAPI w32_size shim_wcscspn(const uint16_t *s, const uint16_t *set);
KIMI_WINAPI int32_t shim__wcsicmp(const uint16_t *a, const uint16_t *b);
KIMI_WINAPI int32_t shim__wcsnicmp(const uint16_t *a, const uint16_t *b, w32_size n);
KIMI_WINAPI int32_t shim_wcscoll(const uint16_t *a, const uint16_t *b);
KIMI_WINAPI int32_t shim__wcsicoll(const uint16_t *a, const uint16_t *b);
KIMI_WINAPI int32_t shim__wcsncoll(const uint16_t *a, const uint16_t *b, w32_size n);
KIMI_WINAPI int32_t shim__wcsnicoll(const uint16_t *a, const uint16_t *b, w32_size n);
KIMI_WINAPI uint16_t *shim__wcslwr(uint16_t *s);
KIMI_WINAPI uint16_t *shim__wcsupr(uint16_t *s);
KIMI_WINAPI w32_size shim_wcsnlen(const uint16_t *s, w32_size cap);
KIMI_WINAPI int32_t shim__memicmp(const void *a, const void *b, w32_size n);
KIMI_WINAPI int32_t shim__strnicmp(const char *a, const char *b, w32_size n);
KIMI_WINAPI int32_t shim__strnicoll(const char *a, const char *b, w32_size n);
KIMI_WINAPI int32_t shim_strcoll(const char *a, const char *b);
KIMI_WINAPI int32_t shim_strncoll(const char *a, const char *b, w32_size n);
KIMI_WINAPI int32_t shim_stricoll(const char *a, const char *b);
KIMI_WINAPI int32_t shim__strcoll(const char *a, const char *b);
KIMI_WINAPI int32_t shim__strncoll(const char *a, const char *b, w32_size n);
KIMI_WINAPI int32_t shim__stricoll(const char *a, const char *b);
KIMI_WINAPI char *shim__strlwr(char *s);
KIMI_WINAPI char *shim__strupr(char *s);
KIMI_WINAPI char *shim_strncat(char *dst, const char *src, w32_size n);
KIMI_WINAPI w32_size shim_strnlen(const char *s, w32_size cap);
KIMI_WINAPI int32_t shim_strcat_s(char *dst, w32_size dstsz, const char *src);
KIMI_WINAPI int32_t shim_strncat_s(char *dst, w32_size dstsz, const char *src, w32_size count);
KIMI_WINAPI int32_t shim_memcpy_s(void *dst, w32_size dstsz, const void *src, w32_size n);
KIMI_WINAPI int32_t shim_memmove_s(void *dst, w32_size dstsz, const void *src, w32_size n);
KIMI_WINAPI int32_t shim_wcscat_s(uint16_t *dst, w32_size dstsz, const uint16_t *src);
KIMI_WINAPI int32_t shim_isalpha(int32_t ch);
KIMI_WINAPI int32_t shim_isdigit(int32_t ch);
KIMI_WINAPI int32_t shim_isalnum(int32_t ch);
KIMI_WINAPI int32_t shim_isxdigit(int32_t ch);
KIMI_WINAPI int32_t shim_isupper(int32_t ch);
KIMI_WINAPI int32_t shim_islower(int32_t ch);
KIMI_WINAPI int32_t shim_isspace(int32_t ch);
KIMI_WINAPI int32_t shim_ispunct(int32_t ch);
KIMI_WINAPI int32_t shim_isprint(int32_t ch);
KIMI_WINAPI int32_t shim_isgraph(int32_t ch);
KIMI_WINAPI int32_t shim_iscntrl(int32_t ch);
KIMI_WINAPI int32_t shim_isblank(int32_t ch);
KIMI_WINAPI int32_t shim_iswalpha(uint32_t ch);
KIMI_WINAPI int32_t shim_iswdigit(uint32_t ch);
KIMI_WINAPI int32_t shim_iswalnum(uint32_t ch);
KIMI_WINAPI int32_t shim_iswxdigit(uint32_t ch);
KIMI_WINAPI int32_t shim_iswupper(uint32_t ch);
KIMI_WINAPI int32_t shim_iswlower(uint32_t ch);
KIMI_WINAPI int32_t shim_iswspace(uint32_t ch);
KIMI_WINAPI int32_t shim_iswpunct(uint32_t ch);
KIMI_WINAPI int32_t shim_iswprint(uint32_t ch);
KIMI_WINAPI uint32_t shim_towupper(uint32_t ch);
KIMI_WINAPI uint32_t shim_towlower(uint32_t ch);
KIMI_WINAPI int32_t shim_wcstol(const uint16_t *s, uint16_t **end, int32_t base);
KIMI_WINAPI w32_ulong shim_wcstoul(const uint16_t *s, uint16_t **end, int32_t base);
KIMI_WINAPI int64_t shim__wcstoi64(const uint16_t *s, uint16_t **end, int32_t base);
KIMI_WINAPI uint64_t shim__wcstoui64(const uint16_t *s, uint16_t **end, int32_t base);
KIMI_WINAPI int32_t shim_wtoi(const uint16_t *s);
KIMI_WINAPI w32_long shim_wtol(const uint16_t *s);
KIMI_WINAPI int64_t shim__wtoi64(const uint16_t *s);
KIMI_WINAPI double shim_wcstod(const uint16_t *s, uint16_t **end);
KIMI_WINAPI w32_long shim_strtol(const char *s, char **end, int32_t base);
KIMI_WINAPI w32_ulong shim_strtoul(const char *s, char **end, int32_t base);
KIMI_WINAPI double shim_strtod(const char *s, char **end);
KIMI_WINAPI int32_t shim__splitpath_s(const char *path, char *drive, w32_size drive_sz, char *dir, w32_size dir_sz, char *fname, w32_size fname_sz, char *ext, w32_size ext_sz);
KIMI_WINAPI void shim__splitpath(const char *path, char *drive, char *dir, char *fname, char *ext);
KIMI_WINAPI int32_t shim__itoa_s(int32_t value, char *buf, w32_size size, int32_t radix);
KIMI_WINAPI char *shim__itoa(int32_t value, char *buf, int32_t radix);
KIMI_WINAPI char *shim__ltoa(w32_long value, char *buf, int32_t radix);
KIMI_WINAPI char *shim__ultoa(w32_ulong value, char *buf, int32_t radix);
KIMI_WINAPI uint16_t *shim__itow(int32_t value, uint16_t *buf, int32_t radix);
KIMI_WINAPI uint16_t *shim__ltow(w32_long value, uint16_t *buf, int32_t radix);
KIMI_WINAPI uint16_t *shim__ultow(w32_ulong value, uint16_t *buf, int32_t radix);
KIMI_WINAPI int32_t shim__i64toa_s(int64_t value, char *buf, w32_size size, int32_t radix);
KIMI_WINAPI w32_ptr shim__wfopen(const uint16_t *path, const uint16_t *mode);
KIMI_WINAPI int32_t shim__wfopen_s(w32_ptr *out, const uint16_t *path, const uint16_t *mode);
KIMI_WINAPI uint16_t *shim_fgetws(uint16_t *buf, int32_t count, w32_ptr stream);
KIMI_WINAPI int32_t shim_fputws(const uint16_t *s, w32_ptr stream);
KIMI_WINAPI uint16_t *shim__wsetlocale(int32_t category, const uint16_t *locale);
KIMI_WINAPI uint16_t *shim__wgetenv(const uint16_t *name);
KIMI_WINAPI int32_t shim__wputenv(const uint16_t *kv);
KIMI_WINAPI void *shim_localtime(const int64_t *when);
KIMI_WINAPI void *shim_gmtime(const int64_t *when);
KIMI_WINAPI void *shim__localtime64(const int64_t *when);
KIMI_WINAPI void *shim__gmtime64(const int64_t *when);
KIMI_WINAPI char *shim_asctime(const void *tmv);
KIMI_WINAPI int32_t shim__wstat(const uint16_t *path, void *out);
KIMI_WINAPI int32_t shim__vsnwprintf(uint16_t *buf, w32_size cap, const uint16_t *fmt, char *va);
KIMI_WINAPI int32_t kimi_do_vsnwprintf(char *slots);
KIMI_WINAPI int32_t kimi_do_swprintf_s(char *slots);
KIMI_WINAPI int32_t kimi_do_snwprintf(char *slots);
KIMI_WINAPI int32_t kimi_do_swprintf(char *slots);
KIMI_WINAPI int32_t shim___stdio_common_vswprintf(uint64_t options, uint16_t *buf, w32_size cap, const uint16_t *fmt, void *locale, char *va);
KIMI_WINAPI int32_t shim___stdio_common_vfwprintf(uint64_t options, w32_ptr stream, const uint16_t *fmt, void *locale, char *va);
KIMI_WINAPI int32_t kimi_do_sprintf_s(char *slots);
KIMI_WINAPI int32_t kimi_do_fwprintf(char *slots);
KIMI_WINAPI int32_t kimi_do_wprintf(char *slots);
KIMI_WINAPI void shim_set_terminate(void *fn);
KIMI_WINAPI void *shim_get_terminate(void);
KIMI_WINAPI void kimi_cxx_terminate(void);
KIMI_WINAPI int32_t shim__XcptFilter(w32_ulong code, void *ptrs);
KIMI_WINAPI void shim__purecall(void);
KIMI_WINAPI void shim__CxxThrowException(void *object, void *type);
KIMI_WINAPI int32_t shim___CxxFrameHandler4(void *rec, void *frame, void *ctx, void *disp);
KIMI_WINAPI int32_t shim___CxxFrameHandler(void *rec, void *frame, void *ctx, void *disp);
KIMI_WINAPI void shim___CxxUnhandledExceptionFilter(void *ptrs);
KIMI_WINAPI void shim__type_info_dtor(void *self);
KIMI_WINAPI int32_t shim__callnewh(w32_size size);
KIMI_WINAPI void *shim___dllonexit(void *fn, void *pbegin, void *pend);
KIMI_WINAPI w32_bool shim_ReadConsoleW(w32_handle h, void *buf, w32_dword units, w32_dword *read, void *control);
KIMI_WINAPI w32_bool shim_FlushConsoleInputBuffer(w32_handle h);
KIMI_WINAPI w32_bool shim_PeekConsoleInputW(w32_handle h, void *recs, w32_dword len, w32_dword *read);
KIMI_WINAPI w32_bool shim_ReadConsoleInputW(w32_handle h, void *recs, w32_dword len, w32_dword *read);
KIMI_WINAPI w32_bool shim_GetNumberOfConsoleInputEvents(w32_handle h, w32_dword *n);
KIMI_WINAPI w32_bool shim_Beep(w32_dword freq, w32_dword dur);
KIMI_WINAPI w32_bool shim_SetConsoleTextAttribute(w32_handle h, uint16_t attr);
KIMI_WINAPI w32_bool shim_SetConsoleCursorPosition(w32_handle h, w32_dword pos);
KIMI_WINAPI w32_bool shim_SetConsoleWindowInfo(w32_handle h, w32_bool absolute, const void *rect);
KIMI_WINAPI w32_bool shim_GetConsoleScreenBufferInfoEx(w32_handle h, void *info);
KIMI_WINAPI w32_bool shim_SetConsoleScreenBufferInfoEx(w32_handle h, const void *info);
KIMI_WINAPI w32_dword shim_GetLargestConsoleWindowSize(w32_handle h);
KIMI_WINAPI w32_bool shim_AttachConsole(w32_dword pid);
KIMI_WINAPI w32_bool shim_GetConsoleCursorInfo(w32_handle h, void *info);
KIMI_WINAPI w32_bool shim_SetConsoleCursorInfo(w32_handle h, const void *info);
KIMI_WINAPI w32_bool shim_FillConsoleOutputCharacterW(w32_handle h, uint16_t ch, w32_dword count, w32_dword coord, w32_dword *written);
KIMI_WINAPI w32_bool shim_WriteConsoleOutputCharacterW(w32_handle h, const void *buf, w32_dword count, w32_dword coord, w32_dword *written);
KIMI_WINAPI w32_bool shim_WriteConsoleOutputAttribute(w32_handle h, const uint16_t *attrs, w32_dword count, w32_dword coord, w32_dword *written);
KIMI_WINAPI w32_bool shim_ReadConsoleOutputCharacterW(w32_handle h, void *buf, w32_dword count, w32_dword coord, w32_dword *read);
KIMI_WINAPI w32_bool shim_ReadConsoleOutputAttribute(w32_handle h, uint16_t *attrs, w32_dword count, w32_dword coord, w32_dword *read);
KIMI_WINAPI w32_bool shim_ScrollConsoleScreenBufferW(w32_handle h, const void *scroll, const void *clip, w32_dword coord, const void *fill);
KIMI_WINAPI w32_bool shim_GetCurrentConsoleFontEx(w32_handle h, w32_bool maximum, void *info);
KIMI_WINAPI w32_bool shim_SetCurrentConsoleFontEx(w32_handle h, w32_bool maximum, const void *info);
KIMI_WINAPI w32_bool shim_GetNumberOfConsoleMouseButtons(w32_dword *buttons);
KIMI_WINAPI w32_bool shim_WriteConsoleInputA(w32_handle h, const void *records, w32_dword count, w32_dword *written);
KIMI_WINAPI w32_bool shim_WriteConsoleOutputW(w32_handle h, const void *buf, w32_dword cells, w32_dword coord, w32_dword *written);
KIMI_WINAPI w32_bool shim_GetShortPathNameW(const uint16_t *long_path, uint16_t *short_path, w32_dword cap);
KIMI_WINAPI w32_bool shim_GetUserPreferredUILanguages(w32_dword flags, w32_dword *count, void *langs, w32_dword *size);
KIMI_WINAPI w32_intptr shim_MulDiv(w32_intptr number, w32_intptr numerator, w32_intptr denominator);
KIMI_WINAPI w32_bool shim_IsBadReadPtr(const void *ptr, size_t size);
KIMI_WINAPI void *shim_GlobalAlloc(w32_dword flags, size_t size);
KIMI_WINAPI void *shim_GlobalLock(void *h);
KIMI_WINAPI w32_bool shim_GlobalUnlock(void *h);
KIMI_WINAPI void *shim_GlobalFree(void *h);
KIMI_WINAPI size_t shim_GlobalSize(void *h);
KIMI_WINAPI void *shim_GlobalReAlloc(void *h, size_t size, w32_dword flags);
KIMI_WINAPI w32_handle shim_CreateJobObjectA(void *sa, const char *name);
KIMI_WINAPI w32_bool shim_AssignProcessToJobObject(w32_handle job, w32_handle process);
KIMI_WINAPI w32_bool shim_TerminateJobObject(w32_handle job, w32_dword exit_code);
KIMI_WINAPI w32_bool shim_CreateTimerQueueTimer(w32_handle *timer, w32_handle queue, void *callback, void *param, w32_dword due, w32_dword period, w32_dword flags);
KIMI_WINAPI w32_bool shim_DeleteTimerQueueTimer(w32_handle queue, w32_handle timer, w32_handle event);
KIMI_WINAPI w32_bool shim_BackupRead(w32_handle h, void *buffer, w32_dword count, w32_dword *read, w32_bool abort, w32_bool *context);
KIMI_WINAPI w32_bool shim_BackupSeek(w32_handle h, w32_dword low, w32_dword high, w32_dword *moved_low, w32_dword *moved_high, void *context);
KIMI_WINAPI w32_bool shim_ReadConsoleOutputW(w32_handle h, void *buf, w32_dword size, w32_dword coord, const void *region);
KIMI_WINAPI w32_bool shim_ScrollConsoleScreenBufferA(w32_handle h, const void *scroll, const void *clip, w32_dword coord, const void *fill);
KIMI_WINAPI w32_handle shim_LocalHandle(const void *ptr);
KIMI_WINAPI w32_bool shim_DebugBreakProcess(w32_handle process);

KIMI_WINAPI void shim_msvcrt__assert(const char *msg, const char *file, unsigned line);
KIMI_WINAPI w32_long shim_msvcrt__fstat(w32_long fd, void *buf);
KIMI_WINAPI uint16_t *shim_msvcrt__wcsdup(const uint16_t *s);
KIMI_WINAPI int shim_msvcrt_fwprintf(FILE *fp, const uint16_t *fmt);
KIMI_WINAPI uint16_t *shim_msvcrt__wgetcwd(uint16_t *buf, int maxlen);
KIMI_WINAPI int shim_msvcrt__wopen(const uint16_t *path, int flags, int mode);
KIMI_WINAPI int shim_msvcrt_fputwc(w32_dword wc, FILE *fp);
KIMI_WINAPI size_t shim_msvcrt_mbstowcs(uint16_t *dst, const char *src, size_t n);
KIMI_WINAPI w32_long shim_kernel32_EnumResourceLanguagesA(void *mod, const char *type, const char *name, void *proc, w32_intptr param);
KIMI_WINAPI w32_long shim_kernel32_EnumSystemLocalesA(void *proc, w32_dword flags);
KIMI_WINAPI w32_long shim_kernel32_GetLocaleInfoA(w32_dword lcid, w32_dword type, char *buf, w32_long cap);

KIMI_WINAPI w32_dword shim_gdi32_GetNearestColor(w32_handle hdc, w32_dword color);
KIMI_WINAPI w32_long shim_gdi32_StartPage(w32_handle hdc);
KIMI_WINAPI w32_long shim_gdi32_EndDoc(w32_handle hdc);
KIMI_WINAPI w32_long shim_gdi32_EnumFontFamiliesW(w32_handle hdc, const uint16_t *face, void *proc, void *param);
KIMI_WINAPI w32_long shim_gdi32_GetTextExtentPointW(w32_handle hdc, const uint16_t *s, w32_long n, void *size);
KIMI_WINAPI w32_long shim_gdi32_GetTextExtentPoint32W(w32_handle hdc, const uint16_t *s, w32_long n, void *size);
KIMI_WINAPI w32_handle shim_gdi32_SelectObject(w32_handle hdc, w32_handle obj);
KIMI_WINAPI w32_handle shim_gdi32_CreateFontIndirectA(const void *lf);
KIMI_WINAPI w32_handle shim_gdi32_CreateFontIndirectW(const void *lf);
KIMI_WINAPI w32_long shim_gdi32_DeleteDC(w32_handle hdc);
KIMI_WINAPI w32_long shim_gdi32_TextOutW(w32_handle hdc, w32_long x, w32_long y, const uint16_t *s, w32_long n);
KIMI_WINAPI w32_dword shim_gdi32_SetTextColor(w32_handle hdc, w32_dword color);
KIMI_WINAPI w32_long shim_gdi32_SetBkMode(w32_handle hdc, w32_long mode);
KIMI_WINAPI w32_dword shim_gdi32_SetBkColor(w32_handle hdc, w32_dword color);
KIMI_WINAPI w32_long shim_gdi32_DeleteObject(w32_handle obj);
KIMI_WINAPI w32_long shim_gdi32_ExtTextOutW(w32_handle hdc, w32_long x, w32_long y, w32_dword opts, const void *rect, const uint16_t *s, w32_dword n, const void *dx);
KIMI_WINAPI w32_long shim_gdi32_ExtTextOutA(w32_handle hdc, w32_long x, w32_long y, w32_dword opts, const void *rect, const char *s, w32_dword n, const void *dx);
KIMI_WINAPI w32_long shim_gdi32_GetTextMetricsA(w32_handle hdc, void *tm);
KIMI_WINAPI w32_dword shim_gdi32_SetTextAlign(w32_handle hdc, w32_dword align);
KIMI_WINAPI w32_long shim_gdi32_SetAbortProc(w32_handle hdc, void *proc);
KIMI_WINAPI w32_long shim_gdi32_StartDocW(w32_handle hdc, const void *doc);
KIMI_WINAPI w32_long shim_gdi32_EndPage(w32_handle hdc);
KIMI_WINAPI w32_dword shim_gdi32_SetPixel(w32_handle hdc, w32_long x, w32_long y, w32_dword color);
KIMI_WINAPI w32_long shim_gdi32_GetDCOrgEx(w32_handle hdc, void *pt);
KIMI_WINAPI w32_handle shim_gdi32_CreateCompatibleDC(w32_handle hdc);
KIMI_WINAPI w32_handle shim_gdi32_CreateFontA(w32_long h, w32_long w, w32_long esc, w32_long orient, w32_long weight, w32_dword italic, w32_dword underline, w32_dword strike, w32_dword charset, w32_dword prec, w32_dword clip, w32_dword pitch, const char *face);
KIMI_WINAPI w32_long shim_gdi32_BitBlt(w32_handle dst, w32_long x, w32_long y, w32_long w, w32_long h, w32_handle src, w32_long sx, w32_long sy, w32_dword rop);
KIMI_WINAPI w32_handle shim_gdi32_GetCurrentObject(w32_handle hdc, w32_dword type);
KIMI_WINAPI w32_long shim_gdi32_GetBkMode(w32_handle hdc);
KIMI_WINAPI w32_handle shim_gdi32_CreateSolidBrush(w32_dword color);
KIMI_WINAPI w32_long shim_gdi32_MoveToEx(w32_handle hdc, w32_long x, w32_long y, void *old);
KIMI_WINAPI w32_long shim_gdi32_GetObjectW(w32_handle obj, w32_long size, void *buf);
KIMI_WINAPI w32_handle shim_gdi32_CreatePen(w32_long style, w32_long width, w32_dword color);
KIMI_WINAPI w32_long shim_gdi32_LineTo(w32_handle hdc, w32_long x, w32_long y);
KIMI_WINAPI w32_long shim_gdi32_GetTextExtentPointA(w32_handle hdc, const char *s, w32_long n, void *size);
KIMI_WINAPI w32_dword shim_gdi32_GetPixel(w32_handle hdc, w32_long x, w32_long y);
KIMI_WINAPI w32_handle shim_gdi32_CreateDCA(const char *driver, const char *device, const char *port, const void *init);
KIMI_WINAPI w32_long shim_gdi32_GdiFlush(void);
KIMI_WINAPI w32_long shim_gdi32_GetDeviceCaps(w32_handle hdc, w32_long index);
KIMI_WINAPI w32_handle shim_gdi32_CreateBitmap(w32_long w, w32_long h, w32_dword planes, w32_dword bits, const void *data);
KIMI_WINAPI w32_long shim_shell32_Shell_NotifyIconA(w32_dword msg, const void *data);
KIMI_WINAPI w32_handle shim_shell32_ShellExecuteW(w32_handle hwnd, const uint16_t *op, const uint16_t *file, const uint16_t *params, const uint16_t *dir, w32_long show);
KIMI_WINAPI void *shim_shell32_CommandLineToArgvW(const uint16_t *cmd, w32_long *argc);
KIMI_WINAPI w32_handle shim_shell32_ExtractIconA(w32_handle inst, const char *exe, w32_long index);
KIMI_WINAPI w32_dword shim_shell32_DragQueryFileW(w32_handle drop, w32_dword index, uint16_t *buf, w32_dword cap);
KIMI_WINAPI w32_dword shim_shell32_DragQueryFileA(w32_handle drop, w32_dword index, char *buf, w32_dword cap);
KIMI_WINAPI w32_long shim_shell32_DragQueryPoint(w32_handle drop, void *pt);
KIMI_WINAPI void shim_shell32_DragAcceptFiles(w32_handle hwnd, w32_long accept);
KIMI_WINAPI void shim_shell32_DragFinish(w32_handle drop);
KIMI_WINAPI w32_long shim_ole32_CoInitialize(void *reserved);
KIMI_WINAPI void shim_ole32_CoUninitialize(void);
KIMI_WINAPI w32_long shim_ole32_OleUninitialize(void);
KIMI_WINAPI w32_long shim_ole32_CoCreateInstance(const void *clsid, void *outer, w32_dword ctx, const void *iid, void **out);
KIMI_WINAPI w32_long shim_ole32_StringFromCLSID(const void *clsid, uint16_t **out);
KIMI_WINAPI void shim_ole32_CoTaskMemFree(void *p);
KIMI_WINAPI w32_long shim_ole32_CoRegisterClassObject(const void *clsid, void *unk, w32_dword ctx, w32_dword flags, w32_dword *reg);
KIMI_WINAPI w32_long shim_ole32_CoRevokeClassObject(w32_dword reg);
KIMI_WINAPI w32_long shim_ole32_OleInitialize(void *reserved);
KIMI_WINAPI w32_handle shim_comctl32_CreateToolbarEx(w32_handle hwnd, w32_dword style, w32_dword id, w32_long nbuttons, w32_dword buttons, w32_handle inst, w32_long bitmap, w32_long bmpcount, w32_long bwidth, w32_long bheight, w32_long uwidth, w32_long uheight, w32_long buttonwidth, w32_long buttonheight, w32_dword imagecount);
KIMI_WINAPI w32_long shim_netapi32_NetUserEnum(const uint16_t *server, w32_dword level, w32_dword filter, void **buf, w32_dword maxlen, w32_dword *read, w32_dword *total, w32_dword *resume);
KIMI_WINAPI w32_long shim_netapi32_NetApiBufferFree(void *buf);
KIMI_WINAPI w32_dword shim_winmm_mciSendStringW(const uint16_t *cmd, uint16_t *ret, w32_dword cap, w32_handle cb);
KIMI_WINAPI w32_dword shim_winmm_mciSendStringA(const char *cmd, char *ret, w32_dword cap, w32_handle cb);
KIMI_WINAPI w32_dword shim_winmm_mciGetDeviceIDA(const char *name);
KIMI_WINAPI w32_long shim_winmm_PlaySoundW(const uint16_t *sound, w32_handle inst, w32_dword flags);
KIMI_WINAPI w32_long shim_comdlg32_GetSaveFileNameW(void *ofn);
KIMI_WINAPI w32_long shim_comdlg32_GetOpenFileNameW(void *ofn);
KIMI_WINAPI w32_long shim_comdlg32_ReplaceTextW(void *fr);
KIMI_WINAPI w32_long shim_comdlg32_FindTextW(void *fr);
KIMI_WINAPI w32_long shim_comdlg32_ChooseFontW(void *cf);
KIMI_WINAPI w32_dword shim_comdlg32_CommDlgExtendedError(void);
KIMI_WINAPI w32_long shim_comdlg32_PrintDlgW(void *pd);
KIMI_WINAPI const char *shim_ws2_inet_ntop(w32_long family, const void *addr, char *buf, size_t len);
KIMI_WINAPI w32_long shim_oleaut32_o2(void *a);
KIMI_WINAPI w32_long shim_oleaut32_o33(void *a);
KIMI_WINAPI w32_long shim_oleaut32_o34(void *a);
KIMI_WINAPI w32_long shim_oleaut32_o161(void *a);
KIMI_WINAPI w32_long shim_oleaut32_o162(void *a);
KIMI_WINAPI w32_long shim_oleaut32_o163(void *a);
KIMI_WINAPI w32_long shim_oleaut32_o186(void *a);
KIMI_WINAPI w32_long shim_oleaut32_o201(void *a);
KIMI_WINAPI w32_long shim_comctl32_o17(void *a);
KIMI_WINAPI w32_dword shim_GetConsoleCP(void);
KIMI_WINAPI w32_bool shim_AllocConsole(void);
KIMI_WINAPI w32_bool shim_FreeConsole(void);
KIMI_WINAPI w32_handle shim_GetConsoleWindow(void);
KIMI_WINAPI w32_bool shim_SetConsoleTitleW(const uint16_t *title);
KIMI_WINAPI w32_bool shim_SetConsoleTitleA(const char *title);
KIMI_WINAPI w32_dword shim_GetConsoleTitleW(uint16_t *buf, w32_dword cap);
KIMI_WINAPI w32_dword shim_GetThreadLocale(void);
KIMI_WINAPI w32_dword shim_GetUserDefaultLCID(void);
KIMI_WINAPI w32_dword shim_GetSystemDefaultLCID(void);
KIMI_WINAPI w32_dword shim_GetUserDefaultUILanguage(void);
KIMI_WINAPI w32_dword shim_GetSystemDefaultUILanguage(void);
KIMI_WINAPI uint16_t shim_GetSystemDefaultLangID(void);
KIMI_WINAPI uint16_t shim_GetUserDefaultLangID(void);
KIMI_WINAPI w32_dword shim_SetThreadUILanguage(w32_dword lang);
KIMI_WINAPI w32_bool shim_SetThreadPreferredUILanguages(w32_dword flags, const void *langs, w32_dword *count);
KIMI_WINAPI int32_t shim_LCIDToLocaleName(w32_dword lcid, uint16_t *name, int32_t cap, w32_dword flags);
KIMI_WINAPI w32_dword shim_LocaleNameToLCID(const uint16_t *name, w32_dword flags);
KIMI_WINAPI w32_bool shim_IsValidLocale(w32_dword lcid, w32_dword flags);
KIMI_WINAPI w32_bool shim_IsValidLocaleName(const uint16_t *name);
KIMI_WINAPI int32_t shim_GetLocaleInfoW(w32_dword lcid, w32_dword lctype, uint16_t *buf, int32_t cap);
KIMI_WINAPI int32_t shim_GetLocaleInfoEx(const uint16_t *name, w32_dword lctype, uint16_t *buf, int32_t cap);
KIMI_WINAPI int32_t shim_CompareStringA(w32_dword lcid, w32_dword flags, const char *a, int32_t alen, const char *b, int32_t blen);
KIMI_WINAPI int32_t shim_CompareStringW(w32_dword lcid, w32_dword flags, const uint16_t *a, int32_t alen, const uint16_t *b, int32_t blen);
KIMI_WINAPI int32_t shim_CompareStringOrdinal(const uint16_t *a, int32_t alen, const uint16_t *b, int32_t blen, w32_bool ignore_case);
KIMI_WINAPI int32_t shim_FindStringOrdinal(w32_dword flags, const uint16_t *hay, int32_t haylen, const uint16_t *needle, int32_t needlelen, w32_bool ignore_case);
KIMI_WINAPI int32_t shim_lstrcmpW(const uint16_t *a, const uint16_t *b);
KIMI_WINAPI int32_t shim_lstrcmpiW(const uint16_t *a, const uint16_t *b);
KIMI_WINAPI w32_bool shim_FoldStringW(w32_dword flags, const uint16_t *src, int32_t srclen, uint16_t *dst, int32_t dstlen);
KIMI_WINAPI w32_bool shim_GetStringTypeW(w32_dword type, const uint16_t *src, int32_t len, uint16_t *out);
KIMI_WINAPI w32_dword shim_FormatMessageW(w32_dword flags, const void *source, w32_dword msgid, w32_dword langid, uint16_t *buf, w32_dword size, void *args);
KIMI_WINAPI w32_bool shim_FileTimeToSystemTime(const void *ft, void *st);
KIMI_WINAPI w32_bool shim_FileTimeToLocalFileTime(const void *ft, void *out);
KIMI_WINAPI w32_bool shim_LocalFileTimeToFileTime(const void *ft, void *out);
KIMI_WINAPI int32_t shim_CompareFileTime(const void *a, const void *b);
KIMI_WINAPI void shim_GetSystemTimePreciseAsFileTime(void *ft);
KIMI_WINAPI w32_dword shim_GetFileAttributesW(const uint16_t *path);
KIMI_WINAPI w32_bool shim_GetFileAttributesExW(const uint16_t *path, w32_dword level, void *info);
KIMI_WINAPI w32_bool shim_GetFileInformationByHandle(w32_handle h, void *info);
KIMI_WINAPI w32_dword shim_GetLongPathNameW(const uint16_t *path, uint16_t *buf, w32_dword cap);
KIMI_WINAPI w32_dword shim_GetLongPathNameA(const char *path, char *buf, w32_dword cap);
KIMI_WINAPI w32_bool shim_HeapSetInformation(w32_handle heap, int32_t cls, void *info, w32_size len);
KIMI_WINAPI w32_bool shim_HeapValidate(w32_handle heap, w32_dword flags, const void *ptr);
KIMI_WINAPI w32_bool shim_GlobalMemoryStatusEx(void *info);
KIMI_WINAPI void shim_GetNativeSystemInfo(void *info);
KIMI_WINAPI w32_bool shim_GetComputerNameW(uint16_t *buf, w32_dword *size);
KIMI_WINAPI w32_bool shim_GetComputerNameExW(int32_t fmt, uint16_t *buf, w32_dword *size);
KIMI_WINAPI w32_dword shim_GetSystemDirectoryW(uint16_t *buf, w32_dword cap);
KIMI_WINAPI w32_dword shim_GetSystemDirectoryA(char *buf, w32_dword cap);
KIMI_WINAPI w32_dword shim_GetWindowsDirectoryW(uint16_t *buf, w32_dword cap);
KIMI_WINAPI w32_bool shim_QueryFullProcessImageNameW(w32_handle proc, w32_dword flags, uint16_t *buf, w32_dword *size);
KIMI_WINAPI w32_bool shim_GetProcessTimes(w32_handle proc, void *creation, void *exit_t, void *kernel_t, void *user_t);
KIMI_WINAPI w32_handle shim_OpenProcess(w32_dword access, w32_bool inherit, w32_dword pid);
KIMI_WINAPI w32_dword shim_GetErrorMode(void);
KIMI_WINAPI w32_dword shim_SetErrorMode(w32_dword mode);
KIMI_WINAPI w32_bool shim_SetThreadErrorMode(w32_dword mode, w32_dword *old);
KIMI_WINAPI w32_dword shim_GetThreadErrorMode(void);
KIMI_WINAPI w32_bool shim_InitOnceExecuteOnce(void *once, void *fn, void *param, void **ctx);
KIMI_WINAPI w32_dword shim_GetCurrentProcessorNumber(void);
KIMI_WINAPI w32_bool shim_AreFileApisANSI(void);
KIMI_WINAPI void shim_SetFileApisToANSI(void);
KIMI_WINAPI void shim_SetFileApisToOEM(void);
KIMI_WINAPI w32_bool shim_IsDBCSLeadByte(uint8_t ch);
KIMI_WINAPI w32_bool shim_ApiSetQueryApiSetPresence(const uint16_t *name, w32_bool *present);
KIMI_WINAPI void shim_DebugBreak(void);
KIMI_WINAPI void shim_OutputDebugStringW(const uint16_t *s);
KIMI_WINAPI w32_dword shim_GetProfileStringA(const char *section, const char *key, const char *def, char *buf, w32_dword cap);
KIMI_WINAPI w32_dword shim_GetProfileStringW(const uint16_t *section, const uint16_t *key, const uint16_t *def, uint16_t *buf, w32_dword cap);
KIMI_WINAPI w32_handle shim_CreateMutexW(void *attrs, w32_bool initial_owner, const uint16_t *name);
KIMI_WINAPI w32_handle shim_CreateMutexA(void *attrs, w32_bool initial_owner, const char *name);
KIMI_WINAPI w32_bool shim_ReleaseMutex(w32_handle h);
KIMI_WINAPI w32_handle shim_CreateSemaphoreW(void *attrs, w32_dword initial, w32_dword max, const uint16_t *name);
KIMI_WINAPI w32_handle shim_CreateSemaphoreExW(void *attrs, w32_dword initial, w32_dword max, const uint16_t *name, w32_dword flags, w32_dword access);
KIMI_WINAPI w32_bool shim_ReleaseSemaphore(w32_handle h, w32_dword count, w32_dword *prev);
KIMI_WINAPI w32_handle shim_OpenEventW(w32_dword access, w32_bool inherit, const uint16_t *name);
KIMI_WINAPI w32_handle shim_OpenMutexW(w32_dword access, w32_bool inherit, const uint16_t *name);
KIMI_WINAPI w32_bool shim_PulseEvent(w32_handle h);
KIMI_WINAPI w32_handle shim_CreateEventExW(void *attrs, const uint16_t *name, w32_dword flags, w32_dword access);
KIMI_WINAPI w32_handle shim_FindFirstFileA(const char *pattern, void *data);
KIMI_WINAPI w32_handle shim_FindFirstFileExA(const char *pattern, int32_t level, void *data, int32_t search_op, const void *filter, w32_dword flags);
KIMI_WINAPI w32_bool shim_FindNextFileA(w32_handle h, void *data);
KIMI_WINAPI w32_dword shim_GetTempPathW(w32_dword cap, uint16_t *buf);
KIMI_WINAPI w32_dword shim_GetTempPathA(w32_dword cap, char *buf);
KIMI_WINAPI w32_dword shim_GetTempPath2W(w32_dword cap, uint16_t *buf);
KIMI_WINAPI w32_dword shim_GetTempPath2A(w32_dword cap, char *buf);
KIMI_WINAPI w32_dword shim_GetTempFileNameA(const char *path, const char *prefix, w32_dword unique, char *out);
KIMI_WINAPI w32_dword shim_GetTempFileNameW(const uint16_t *path, const uint16_t *prefix, w32_dword unique, uint16_t *out);
KIMI_WINAPI w32_bool shim_GetFileAttributesExA(const char *path, w32_dword level, void *info);
KIMI_WINAPI w32_bool shim_CreateDirectoryW(const uint16_t *path, void *sa);
KIMI_WINAPI w32_bool shim_RemoveDirectoryW(const uint16_t *path);
KIMI_WINAPI w32_bool shim_CopyFileW(const uint16_t *src, const uint16_t *dst, w32_bool fail_if);
KIMI_WINAPI w32_bool shim_MoveFileW(const uint16_t *src, const uint16_t *dst);
KIMI_WINAPI int32_t shim_GetDriveTypeW(const uint16_t *root);
KIMI_WINAPI int32_t shim_GetDriveTypeA(const char *root);
KIMI_WINAPI w32_bool shim_GetDiskFreeSpaceA(const char *root, w32_dword *spc, w32_dword *bps, w32_dword *free_clusters, w32_dword *total_clusters);
KIMI_WINAPI w32_bool shim_GetDiskFreeSpaceExW(const uint16_t *root, void *free_to_caller, void *total, void *total_free);
KIMI_WINAPI w32_handle shim_CreateFileMappingA(w32_handle file, void *attrs, w32_dword protect, w32_dword size_hi, w32_dword size_lo, const char *name);
KIMI_WINAPI w32_handle shim_CreateFileMappingW(w32_handle file, void *attrs, w32_dword protect, w32_dword size_hi, w32_dword size_lo, const uint16_t *name);
KIMI_WINAPI w32_handle shim_OpenFileMappingA(w32_dword access, w32_bool inherit, const char *name);
KIMI_WINAPI w32_handle shim_OpenFileMappingW(w32_dword access, w32_bool inherit, const uint16_t *name);
KIMI_WINAPI void *shim_MapViewOfFile(w32_handle h, w32_dword access, w32_dword off_hi, w32_dword off_lo, w32_size len);
KIMI_WINAPI void *shim_MapViewOfFileEx(w32_handle h, w32_dword access, w32_dword off_hi, w32_dword off_lo, w32_size len, void *addr);
KIMI_WINAPI w32_bool shim_UnmapViewOfFile(const void *addr);
KIMI_WINAPI w32_bool shim_FlushViewOfFile(const void *addr, w32_size len);
KIMI_WINAPI w32_bool shim_GetOverlappedResult(w32_handle h, const void *ov, w32_dword *moved, w32_bool wait);
KIMI_WINAPI w32_bool shim_LockFile(w32_handle h, w32_dword lo, w32_dword hi, w32_dword nlo, w32_dword nhi);
KIMI_WINAPI w32_bool shim_UnlockFile(w32_handle h, w32_dword lo, w32_dword hi, w32_dword nlo, w32_dword nhi);
KIMI_WINAPI void *shim_CreateFileMappingFromApp(void *file, void *attrs, w32_dword protect, uint64_t size, const uint16_t *name);
KIMI_WINAPI w32_bool shim_GetVersionExW(void *info);
KIMI_WINAPI w32_dword shim_GetProcessId(w32_handle proc);
KIMI_WINAPI w32_bool shim_GetExitCodeProcess(w32_handle proc, w32_dword *code);
KIMI_WINAPI w32_dword shim_SetHandleCount(w32_dword n);
KIMI_WINAPI void *shim_ResolveDelayLoadedAPI(void *base, const void *descr, void *failure_hook, void *null_hook, void *thunk_addr);
KIMI_WINAPI void *shim_DelayLoadFailureHook(const char *dll, const char *proc);
KIMI_WINAPI void shim_RtlZeroMemory(void *dst, w32_size len);
KIMI_WINAPI void shim_RtlFillMemory(void *dst, w32_size len, uint8_t fill);
KIMI_WINAPI void shim_RtlFillMemory2(void *dst, w32_size len, w32_dword fill);
KIMI_WINAPI void shim_RtlCopyMemory(void *dst, const void *src, w32_size len);
KIMI_WINAPI void shim_RtlMoveMemory(void *dst, const void *src, w32_size len);
KIMI_WINAPI w32_size shim_RtlCompareMemory(const void *a, const void *b, w32_size len);
KIMI_WINAPI w32_size shim_RtlCompareMemoryUlong(const void *a, w32_size len, w32_dword value);
KIMI_WINAPI w32_bool shim_RtlEqualMemory(const void *a, const void *b, w32_size len);
KIMI_WINAPI void *shim_RtlImageNtHeader(void *base);
KIMI_WINAPI void *shim_RtlImageDirectoryEntryToData(void *base, w32_bool mapped, w32_dword dir, w32_dword *size);
KIMI_WINAPI void *shim_RtlPcToFileHeader(void *pc, void **base);
KIMI_WINAPI w32_dword shim_RtlGetVersion(void *info);
KIMI_WINAPI w32_dword shim_RtlVerifyVersionInfo(const void *info, w32_dword type_mask, uint64_t cond_mask);
KIMI_WINAPI void *shim_RtlAllocateHeap(w32_handle heap, w32_dword flags, w32_size size);
KIMI_WINAPI w32_bool shim_RtlFreeHeap(w32_handle heap, w32_dword flags, void *ptr);
KIMI_WINAPI void *shim_RtlReAllocateHeap(w32_handle heap, w32_dword flags, void *ptr, w32_size size);
KIMI_WINAPI w32_size shim_RtlSizeHeap(w32_handle heap, w32_dword flags, const void *ptr);
KIMI_WINAPI w32_dword shim_RtlGetLastWin32Error(void);
KIMI_WINAPI void shim_RtlSetLastWin32Error(w32_dword err);
KIMI_WINAPI void shim_RtlRestoreLastWin32Error(w32_dword err);
KIMI_WINAPI void shim_RtlInitUnicodeString(void *dst, const uint16_t *src);
KIMI_WINAPI w32_dword shim_RtlMultiByteToUnicodeN(uint16_t *dst, w32_dword max_bytes, w32_dword *written, const char *src, w32_dword src_bytes);
KIMI_WINAPI w32_dword shim_RtlUnicodeToMultiByteN(char *dst, w32_dword max_bytes, w32_dword *written, const uint16_t *src, w32_dword src_bytes);
KIMI_WINAPI w32_dword shim_RtlUnicodeToOemN(char *dst, w32_dword max_bytes, w32_dword *written, const uint16_t *src, w32_dword src_bytes);
KIMI_WINAPI w32_dword shim_RtlOemStringToUnicodeString(void *dst, const char *src, uint8_t allocate);
KIMI_WINAPI w32_bool shim_RtlTimeToSecondsSince1970(const uint64_t *nt_time, w32_dword *secs);
KIMI_WINAPI w32_dword shim_NtQuerySystemTime(uint64_t *out);
KIMI_WINAPI w32_dword shim_NtQuerySystemInformationEx(w32_dword cls, const void *in, w32_dword in_len, void *out, w32_dword out_len, w32_dword *ret_len);
KIMI_WINAPI w32_dword shim_NtQuerySystemInformation(w32_dword cls, void *out, w32_dword out_len, w32_dword *ret_len);
KIMI_WINAPI w32_dword shim_NtQueryInformationProcess(w32_handle proc, w32_dword cls, void *out, w32_dword out_len, w32_dword *ret_len);
KIMI_WINAPI w32_dword shim_NtClose(w32_handle h);
KIMI_WINAPI w32_dword shim_RtlNtStatusToDosError(w32_dword status);
KIMI_WINAPI w32_dword shim_DbgPrint(void);
KIMI_WINAPI w32_dword shim_DbgPrintEx(void);
KIMI_WINAPI void shim_WinSqmIncrementDWORD(w32_dword data, w32_dword flag, w32_dword size);
KIMI_WINAPI void shim_RtlUnwind(void);
KIMI_WINAPI void shim_RtlRestoreContext(void);
KIMI_WINAPI w32_dword shim_NtCreateFile(void);
KIMI_WINAPI w32_dword shim_NtOpenFile(void);
KIMI_WINAPI w32_dword shim_NtQueryVolumeInformationFile(void);
KIMI_WINAPI w32_dword shim_NtQueryInformationFile(void);
KIMI_WINAPI w32_dword shim_NtQueryDirectoryFile(void);
KIMI_WINAPI void *shim_InitSecurityInterfaceW(void);
KIMI_WINAPI void *shim_InitSecurityInterfaceA(void);
KIMI_WINAPI w32_dword shim_LsaOpenPolicy(void);
KIMI_WINAPI w32_dword shim_LsaClose(void);
KIMI_WINAPI w32_dword shim_LsaQueryInformationPolicy(void);
KIMI_WINAPI w32_dword shim_LsaFreeMemory(void);
KIMI_WINAPI w32_dword shim_LsaEnumerateAccountRights(void);
KIMI_WINAPI w32_dword shim_LsaAddAccountRights(void);
KIMI_WINAPI w32_dword shim_LsaRemoveAccountRights(void);
/* ---- variadic CRT stubs (asm spill+custom formatter, see win32_printf.c) ---- */
void kimi_stub_printf(void);
void kimi_stub_fprintf(void);
void kimi_stub_sprintf(void);
void kimi_stub_snprintf(void);
void kimi_stub_sprintf_s(void);
void kimi_stub_swprintf_s(void);
void kimi_stub_fwprintf(void);
void kimi_stub_wprintf(void);
/* Implemented in win32_kernel32.c but never declared before. */
KIMI_WINAPI w32_dword shim_GetModuleFileNameW(w32_handle mod, uint16_t *buf, w32_dword cap);
/* ---- variadic wide printf stubs ---- */
void kimi_stub_swprintf(void);
void kimi_cxx_terminate(void);
extern uint16_t *kimi_w32_wcmdln;
/* ---- advapi32 / user32 / kernel32 ext4 (win32_advapi.c, win32_user32.c, win32_kernel_ext4.c) ---- */
KIMI_WINAPI w32_dword shim_RegOpenKeyExW(w32_handle hkey, const uint16_t *sub, w32_dword options, w32_dword desired, w32_dword *result);
KIMI_WINAPI w32_dword shim_RegOpenKeyExA(w32_handle hkey, const char *sub, w32_dword options, w32_dword desired, w32_dword *result);
KIMI_WINAPI w32_dword shim_RegOpenKeyW(w32_handle hkey, const uint16_t *sub, w32_dword *result);
KIMI_WINAPI w32_dword shim_RegOpenKeyA(w32_handle hkey, const char *sub, w32_dword *result);
KIMI_WINAPI w32_dword shim_RegCloseKey(w32_handle hkey);
KIMI_WINAPI w32_dword shim_RegQueryValueExW(w32_handle hkey, const uint16_t *name, w32_dword *reserved, w32_dword *type, unsigned char *data, w32_dword *cbData);
KIMI_WINAPI w32_dword shim_RegQueryValueExA(w32_handle hkey, const char *name, w32_dword *reserved, w32_dword *type, unsigned char *data, w32_dword *cbData);
KIMI_WINAPI w32_dword shim_RegQueryValueW(w32_handle hkey, const uint16_t *name, uint16_t *data, w32_dword *cbData);
KIMI_WINAPI w32_dword shim_RegQueryValueA(w32_handle hkey, const char *name, char *data, w32_dword *cbData);
KIMI_WINAPI w32_dword shim_RegSetValueExW(w32_handle hkey, const uint16_t *name, w32_dword reserved, w32_dword type, const unsigned char *data, w32_dword cbData);
KIMI_WINAPI w32_dword shim_RegSetValueW(w32_handle hkey, const uint16_t *sub, w32_dword type, const uint16_t *data, w32_dword cbData);
KIMI_WINAPI w32_dword shim_RegCreateKeyExW(w32_handle hkey, const uint16_t *sub, w32_dword reserved, uint16_t *cls, w32_dword options, w32_dword desired, void *sa, w32_dword *result, w32_dword *disposition);
KIMI_WINAPI w32_dword shim_RegCreateKeyExA(w32_handle hkey, const char *sub, w32_dword reserved, char *cls, w32_dword options, w32_dword desired, void *sa, w32_dword *result, w32_dword *disposition);
KIMI_WINAPI w32_dword shim_RegDeleteKeyW(w32_handle hkey, const uint16_t *sub);
KIMI_WINAPI w32_dword shim_RegDeleteValueW(w32_handle hkey, const uint16_t *name);
KIMI_WINAPI w32_dword shim_RegEnumKeyExW(w32_handle hkey, w32_dword index, uint16_t *name, w32_dword *cchName, w32_dword *reserved, uint16_t *cls, w32_dword *cchClass, void *lastWrite);
KIMI_WINAPI w32_dword shim_RegEnumValueW(w32_handle hkey, w32_dword index, uint16_t *name, w32_dword *cchName, w32_dword *reserved, w32_dword *type, unsigned char *data, w32_dword *cbData);
KIMI_WINAPI w32_dword shim_RegQueryInfoKeyW(w32_handle hkey, uint16_t *cls, w32_dword *cchClass, w32_dword *reserved, w32_dword *subKeys, w32_dword *maxSubKey, w32_dword *maxClass, w32_dword *values, w32_dword *maxValueName, w32_dword *maxValueData, w32_dword *secDesc, void *lastWrite);
KIMI_WINAPI w32_dword shim_RegGetValueW(w32_handle hkey, const uint16_t *sub, const uint16_t *value, w32_dword flags, w32_dword *type, void *data, w32_dword *cbData);
KIMI_WINAPI int32_t shim_IsTextUnicode(const void *buf, int32_t size, int32_t *flags);
KIMI_WINAPI w32_dword shim_CharUpperBuffW(uint16_t *s, w32_dword n);
KIMI_WINAPI w32_dword shim_CharLowerBuffW(uint16_t *s, w32_dword n);
KIMI_WINAPI w32_dword shim_CharUpperBuffA(char *s, w32_dword n);
KIMI_WINAPI w32_dword shim_CharLowerBuffA(char *s, w32_dword n);
KIMI_WINAPI int32_t shim_LoadStringW(w32_handle instance, w32_dword id, uint16_t *buf, int32_t cap);
KIMI_WINAPI int32_t shim_LoadStringA(w32_handle instance, w32_dword id, char *buf, int32_t cap);
KIMI_WINAPI int32_t shim_MessageBoxW(w32_handle owner, const uint16_t *text, const uint16_t *caption, w32_dword type);
KIMI_WINAPI int32_t shim_MessageBoxA(w32_handle owner, const char *text, const char *caption, w32_dword type);
KIMI_WINAPI w32_bool shim_MessageBeep(w32_dword type);
KIMI_WINAPI w32_ptr shim_GetDesktopWindow(void);
KIMI_WINAPI int32_t shim_GetSystemMetrics(int32_t index);
KIMI_WINAPI w32_dword shim_GetEnvironmentVariableW(const uint16_t *name, uint16_t *buf, w32_dword cap);
KIMI_WINAPI w32_dword shim_GetCurrentDirectoryW(w32_dword cap, uint16_t *buf);
KIMI_WINAPI w32_handle shim_FindFirstFileExW(const uint16_t *pattern, w32_dword level, void *data, w32_dword search_op, void *filter, w32_dword flags);
KIMI_WINAPI int32_t shim_GetTimeFormatW(w32_dword locale, w32_dword flags, const void *systime, const uint16_t *pic, uint16_t *buf, int32_t cap);
KIMI_WINAPI int32_t shim_GetDateFormatW(w32_dword locale, w32_dword flags, const void *systime, const uint16_t *pic, uint16_t *buf, int32_t cap);
KIMI_WINAPI w32_ptr shim_CreateThreadpoolTimer(void *callback, void *ctx, void *environment);
KIMI_WINAPI void shim_SetThreadpoolTimer(w32_ptr timer, void *due, w32_dword ms, w32_dword period);
KIMI_WINAPI void shim_WaitForThreadpoolTimerCallbacks(w32_ptr timer, w32_bool cancel);
KIMI_WINAPI void shim_CloseThreadpoolTimer(w32_ptr timer);
KIMI_WINAPI w32_bool shim_IsThreadpoolTimerSet(w32_ptr timer);
KIMI_WINAPI w32_ptr shim_CreateThreadpoolWait(void *callback, void *ctx, void *environment);
KIMI_WINAPI void shim_SetThreadpoolWait(w32_ptr wait, w32_handle handle, void *timeout);
KIMI_WINAPI void shim_WaitForThreadpoolWaitCallbacks(w32_ptr wait, w32_bool cancel);
KIMI_WINAPI void shim_CloseThreadpoolWait(w32_ptr wait);
KIMI_WINAPI w32_ptr shim_CreateThreadpoolWork(void *callback, void *ctx, void *environment);
KIMI_WINAPI void shim_SubmitThreadpoolWork(w32_ptr work);
KIMI_WINAPI void shim_WaitForThreadpoolWorkCallbacks(w32_ptr work, w32_bool cancel);
KIMI_WINAPI void shim_CloseThreadpoolWork(w32_ptr work);
KIMI_WINAPI w32_bool shim_TrySubmitThreadpoolCallback(void *callback, void *ctx, void *environment);
KIMI_WINAPI w32_ptr shim_CreateThreadpoolCleanupGroup(void);
KIMI_WINAPI void shim_CloseThreadpoolCleanupGroup(w32_ptr group);
KIMI_WINAPI void shim_CloseThreadpoolCleanupGroupMembers(w32_ptr group, w32_bool cancel, void *ctx);
KIMI_WINAPI void shim_SetThreadpoolCallbackCleanupGroup(void *environment, w32_ptr group, void *fn);
KIMI_WINAPI w32_ptr shim_CreateThreadpool(void *environment);
KIMI_WINAPI void shim_CloseThreadpool(w32_ptr pool);
KIMI_WINAPI w32_handle shim_FindFirstChangeNotificationW(const uint16_t *path, w32_bool subtree, w32_dword filter);
KIMI_WINAPI w32_bool shim_FindNextChangeNotification(w32_handle change);
KIMI_WINAPI w32_bool shim_FindCloseChangeNotification(w32_handle change);
KIMI_WINAPI w32_handle shim_OpenSemaphoreW(w32_dword access, w32_bool inherit, const uint16_t *name);
KIMI_WINAPI w32_handle shim_OpenSemaphoreA(w32_dword access, w32_bool inherit, const char *name);
/* ---- version.dll / shlwapi.dll / user32 character helpers ---- */
KIMI_WINAPI w32_dword shim_GetFileVersionInfoSizeW(const uint16_t *wpath, w32_dword *handle);
KIMI_WINAPI w32_dword shim_GetFileVersionInfoSizeA(const char *path, w32_dword *handle);
KIMI_WINAPI w32_dword shim_GetFileVersionInfoSizeExW(w32_dword flags, const uint16_t *wpath, w32_dword *handle);
KIMI_WINAPI w32_dword shim_GetFileVersionInfoSizeExA(w32_dword flags, const char *path, w32_dword *handle);
KIMI_WINAPI w32_bool shim_GetFileVersionInfoW(const uint16_t *wpath, w32_dword handle, w32_dword len, void *block);
KIMI_WINAPI w32_bool shim_GetFileVersionInfoA(const char *path, w32_dword handle, w32_dword len, void *block);
KIMI_WINAPI w32_bool shim_GetFileVersionInfoExW(w32_dword flags, const uint16_t *wpath, w32_dword handle, w32_dword len, void *block);
KIMI_WINAPI w32_bool shim_GetFileVersionInfoExA(w32_dword flags, const char *path, w32_dword handle, w32_dword len, void *block);
KIMI_WINAPI w32_bool shim_VerQueryValueW(const void *block, const uint16_t *sub, void **buf, w32_dword *len);
KIMI_WINAPI w32_bool shim_VerQueryValueA(const void *block, const char *sub, void **buf, w32_dword *len);
KIMI_WINAPI w32_dword shim_VerLanguageNameW(w32_dword lang, uint16_t *buf, w32_dword cap);
KIMI_WINAPI w32_bool shim_StrTrimW(uint16_t *s, const uint16_t *trim);
KIMI_WINAPI w32_bool shim_StrTrimA(char *s, const char *trim);
KIMI_WINAPI int32_t shim_StrCmpW(const uint16_t *a, const uint16_t *b);
KIMI_WINAPI int32_t shim_StrCmpIW(const uint16_t *a, const uint16_t *b);
KIMI_WINAPI int32_t shim_StrCmpA(const char *a, const char *b);
KIMI_WINAPI int32_t shim_StrCmpIA(const char *a, const char *b);
KIMI_WINAPI uint16_t *shim_PathFindFileNameW(uint16_t *path);
KIMI_WINAPI char *shim_PathFindFileNameA(char *path);
KIMI_WINAPI uint16_t *shim_CharUpperW(uint16_t *s);
KIMI_WINAPI uint16_t *shim_CharLowerW(uint16_t *s);
KIMI_WINAPI char *shim_CharUpperA(char *s);
KIMI_WINAPI char *shim_CharLowerA(char *s);
KIMI_WINAPI uint16_t *shim_CharNextW(uint16_t *s);
KIMI_WINAPI uint16_t *shim_CharPrevW(uint16_t *start, uint16_t *cur);
KIMI_WINAPI char *shim_CharNextA(char *s);
KIMI_WINAPI char *shim_CharPrevA(char *start, char *cur);
KIMI_WINAPI w32_bool shim_GenerateConsoleCtrlEvent(w32_dword event, w32_dword group);
KIMI_WINAPI w32_handle shim_FindResourceW(w32_handle module, const uint16_t *name, const uint16_t *type);
KIMI_WINAPI w32_handle shim_FindResourceA(w32_handle module, const char *name, const char *type);
KIMI_WINAPI w32_handle shim_FindResourceExW(w32_handle module, const uint16_t *type, const uint16_t *name, w32_dword lang);
KIMI_WINAPI w32_handle shim_FindResourceExA(w32_handle module, const char *type, const char *name, w32_dword lang);
KIMI_WINAPI w32_ptr shim_LoadResource(w32_handle mod, w32_handle res);
KIMI_WINAPI w32_ptr shim_LockResource(w32_ptr res);
KIMI_WINAPI w32_dword shim_SizeofResource(w32_handle mod, w32_handle res);
KIMI_WINAPI w32_bool shim_FreeResource(w32_handle res);
KIMI_WINAPI w32_handle shim_CreateMutexExW(const void *attrs, const uint16_t *name, w32_dword flags, w32_dword access);
KIMI_WINAPI w32_dword shim_K32GetProcessImageFileNameW(w32_handle proc, uint16_t *buf, w32_dword cap);
KIMI_WINAPI int32_t shim_vfwprintf(w32_ptr stream, const uint16_t *fmt, void *va);
KIMI_WINAPI void shim__swab(const char *src, char *dst, int32_t n);
KIMI_WINAPI void *shim__cxx_init_exception(void *self, const char *const *msg, int32_t code);
KIMI_WINAPI const char *shim__cxx_exception_what(void *self);
KIMI_WINAPI void shim__cxx_operator_delete(void *p);
KIMI_WINAPI uint16_t *shim_wcscpy(uint16_t *dst, const uint16_t *src);
KIMI_WINAPI uint16_t *shim_wcsncpy(uint16_t *dst, const uint16_t *src, size_t n);
KIMI_WINAPI uint16_t *shim_wcscat(uint16_t *dst, const uint16_t *src);
KIMI_WINAPI uint16_t *shim_wcsncat(uint16_t *dst, const uint16_t *src, size_t n);
KIMI_WINAPI void *shim_wmemcpy(void *dst, const void *src, size_t n);
KIMI_WINAPI void *shim_wmemmove(void *dst, const void *src, size_t n);
KIMI_WINAPI void *shim_wmemset(void *dst, int c, size_t n);
KIMI_WINAPI int32_t shim_wmemcmp(const void *a, const void *b, size_t n);
KIMI_WINAPI uint16_t *shim_wmemchr(const uint16_t *s, uint16_t c, size_t n);
KIMI_WINAPI w32_dword shim_wctype(const uint16_t *name);
KIMI_WINAPI int32_t shim_iswctype(uint32_t c, w32_dword mask);
/* ---- honest-failure modules ---- */
#define KIMI_UNSUP_PROTOS(name, ret) KIMI_WINAPI ret shim_##name(void);
KIMI_UNSUP_PROTOS(CryptDecodeObjectEx, w32_bool)
KIMI_UNSUP_PROTOS(CertFreeCertificateContext, w32_bool)
KIMI_UNSUP_PROTOS(CertCloseStore, w32_bool)
KIMI_UNSUP_PROTOS(CertGetCertificateChain, w32_bool)
KIMI_UNSUP_PROTOS(CertFindCertificateInStore, void *)
KIMI_UNSUP_PROTOS(CertOpenStore, void *)
KIMI_UNSUP_PROTOS(CertFindExtension, void *)
KIMI_UNSUP_PROTOS(CertFreeCertificateChainEngine, void)
KIMI_UNSUP_PROTOS(CertAddCertificateContextToStore, w32_bool)
KIMI_UNSUP_PROTOS(CryptQueryObject, w32_bool)
KIMI_UNSUP_PROTOS(CertCreateCertificateChainEngine, w32_bool)
KIMI_UNSUP_PROTOS(CertGetNameStringW, w32_dword)
KIMI_UNSUP_PROTOS(CertFreeCertificateChain, void)
KIMI_UNSUP_PROTOS(CertEnumCertificatesInStore, void *)
KIMI_UNSUP_PROTOS(CryptStringToBinaryW, w32_bool)
KIMI_UNSUP_PROTOS(PFXImportCertStore, void *)
KIMI_UNSUP_PROTOS(CryptDestroyHash, w32_bool)
KIMI_UNSUP_PROTOS(CryptCreateHash, w32_bool)
KIMI_UNSUP_PROTOS(CryptHashData, w32_bool)
KIMI_UNSUP_PROTOS(CryptGetHashParam, w32_bool)
KIMI_UNSUP_PROTOS(if_nametoindex, w32_dword)
KIMI_UNSUP_PROTOS(InitSecurityInterfaceW, void *)
#undef KIMI_UNSUP_PROTOS
/* ---- busybox-w32 compatibility surface (win32_compat_*.c) ---- */
KIMI_WINAPI w32_handle shim_CreateConsoleScreenBuffer(w32_dword access, w32_dword share, const void *sa, w32_dword flags, const void *reserved);
KIMI_WINAPI w32_handle shim_CreateNamedPipeA(const char *name, w32_dword openmode, w32_dword pipemode, w32_dword instances, w32_dword outbuf, w32_dword inbuf, w32_dword timeout, const void *sa);
KIMI_WINAPI w32_bool shim_ConnectNamedPipe(w32_handle h, void *overlapped);
KIMI_WINAPI w32_bool shim_DisconnectNamedPipe(w32_handle h);
KIMI_WINAPI w32_bool shim_WaitNamedPipeA(const char *name, w32_dword timeout_ms);
KIMI_WINAPI w32_bool shim_WaitNamedPipeW(const uint16_t *name, w32_dword timeout_ms);
KIMI_WINAPI w32_bool shim_CreatePipe(w32_handle *read_h, w32_handle *write_h, const void *sa, w32_dword size);
KIMI_WINAPI w32_bool shim_CreateProcessA(const char *app, char *cmdline, const void *pa, const void *ta, w32_bool inherit, w32_dword flags, const void *env, const char *cwd, const void *si, void *pi);
KIMI_WINAPI w32_handle shim_CreateRemoteThread(w32_handle proc, const void *sa, w32_size stack, void *start, void *param, w32_dword flags, w32_dword *tid);
KIMI_WINAPI w32_bool shim_DeviceIoControl(w32_handle h, w32_dword code, const void *in, w32_dword inlen, void *out, w32_dword outlen, w32_dword *returned, void *ov);
KIMI_WINAPI w32_bool shim_FillConsoleOutputAttribute(w32_handle h, w32_word attr, w32_dword count, w32_dword coord, w32_dword *written);
KIMI_WINAPI w32_bool shim_FillConsoleOutputCharacterA(w32_handle h, char ch, w32_dword count, w32_dword coord, w32_dword *written);
KIMI_WINAPI w32_handle shim_FindFirstVolumeA(char *buf, w32_dword cap);
KIMI_WINAPI w32_handle shim_FindFirstVolumeW(uint16_t *buf, w32_dword cap);
KIMI_WINAPI w32_bool shim_FindNextVolumeA(w32_handle h, char *buf, w32_dword cap);
KIMI_WINAPI w32_bool shim_FindNextVolumeW(w32_handle h, uint16_t *buf, w32_dword cap);
KIMI_WINAPI w32_bool shim_FindVolumeClose(w32_handle h);
KIMI_WINAPI w32_dword shim_GetCompressedFileSizeA(const char *path, w32_dword *high);
KIMI_WINAPI w32_dword shim_GetConsoleTitleA(char *buf, w32_dword cap);
KIMI_WINAPI w32_bool shim_GetDiskFreeSpaceExA(const char *dir, uint64_t *free_avail, uint64_t *total, uint64_t *total_free);
KIMI_WINAPI w32_dword shim_GetLogicalDrives(void);
KIMI_WINAPI w32_bool shim_GetProcessAffinityMask(w32_handle h, w32_size *proc, w32_size *sys);
KIMI_WINAPI w32_bool shim_GetVolumeInformationA(const char *root, char *name, w32_dword namecap, w32_dword *serial, w32_dword *maxcomp, w32_dword *flags, char *fsname, w32_dword fscap);
KIMI_WINAPI w32_bool shim_GetVolumeInformationW(const uint16_t *root, uint16_t *name, w32_dword namecap, w32_dword *serial, w32_dword *maxcomp, w32_dword *flags, uint16_t *fsname, w32_dword fscap);
KIMI_WINAPI w32_bool shim_GetVolumeNameForVolumeMountPointA(const char *mnt, char *buf, w32_dword cap);
KIMI_WINAPI w32_bool shim_GetVolumeNameForVolumeMountPointW(const uint16_t *mnt, uint16_t *buf, w32_dword cap);
KIMI_WINAPI w32_bool shim_GetVolumePathNamesForVolumeNameA(const char *volume, char *buf, w32_dword cap, w32_dword *needed);
KIMI_WINAPI w32_bool shim_GetVolumePathNamesForVolumeNameW(const uint16_t *volume, uint16_t *buf, w32_dword cap, w32_dword *needed);
KIMI_WINAPI w32_bool shim_IsValidCodePage(w32_dword cp);
KIMI_WINAPI w32_bool shim_IsWow64Process(w32_handle h, int32_t *result);
KIMI_WINAPI w32_bool shim_LockFileEx(w32_handle h, w32_dword flags, w32_dword reserved, w32_dword low, w32_dword high, void *ov);
KIMI_WINAPI w32_bool shim_MoveFileExA(const char *from, const char *to, w32_dword flags);
KIMI_WINAPI w32_bool shim_Process32First(w32_handle snap, void *entry);
KIMI_WINAPI w32_bool shim_Process32Next(w32_handle snap, void *entry);
KIMI_WINAPI w32_bool shim_ReadConsoleInputA(w32_handle h, void *records, w32_dword count, w32_dword *read);
KIMI_WINAPI w32_bool shim_ReadDirectoryChangesW(w32_handle h, void *buf, w32_dword len, w32_bool subtree, w32_dword filter, w32_dword *returned, void *ov, void *routine, void *param);
KIMI_WINAPI w32_bool shim_ReadProcessMemory(w32_handle h, const void *addr, void *buf, w32_size size, w32_size *read);
KIMI_WINAPI w32_bool shim_SetConsoleActiveScreenBuffer(w32_handle h);
KIMI_WINAPI w32_bool shim_SetConsoleCP(w32_dword cp);
KIMI_WINAPI w32_bool shim_SetConsoleScreenBufferSize(w32_handle h, w32_dword size);
KIMI_WINAPI w32_bool shim_SetEnvironmentVariableA(const char *name, const char *value);
KIMI_WINAPI w32_bool shim_SetFileAttributesA(const char *path, w32_dword attr);
KIMI_WINAPI w32_bool shim_SetHandleInformation(w32_handle h, w32_dword mask, w32_dword flags);
KIMI_WINAPI w32_bool shim_SetSystemTime(const void *st);
KIMI_WINAPI int32_t shim__access(const char *path, int32_t mode);
KIMI_WINAPI int32_t shim__chdir(const char *path);
KIMI_WINAPI int32_t shim__chmod(const char *path, int32_t mode);
KIMI_WINAPI int32_t shim__creat(const char *path, int32_t pmode);
KIMI_WINAPI char *shim__ctime64(const int64_t *when);
KIMI_WINAPI int32_t shim__dup(int32_t fd);
KIMI_WINAPI int32_t shim__dup2(int32_t oldfd, int32_t newfd);
KIMI_WINAPI int32_t shim_fcntl(int32_t fd, int32_t cmd, int32_t arg);
KIMI_WINAPI int32_t shim__filbuf(w32_ptr stream);
KIMI_WINAPI int32_t shim__getche(void);
KIMI_WINAPI char *shim__getcwd(char *buf, int32_t cap);
KIMI_WINAPI char *shim__mktemp(char *tpl);
KIMI_WINAPI int64_t shim__mktime64(const void *tmv);
KIMI_WINAPI int32_t shim__open(const char *path, int32_t oflag, int32_t pmode);
KIMI_WINAPI w32_intptr shim__open_osfhandle(w32_intptr osf, int32_t flags);
KIMI_WINAPI int32_t shim__pipe(int32_t *pfds, w32_dword psize, int32_t mode);
KIMI_WINAPI int32_t shim__rmdir(const char *path);
KIMI_WINAPI int32_t shim__setjmp(void *buf);
KIMI_WINAPI w32_intptr shim__spawnve(int32_t mode, const char *path, char *const *argv, char *const *envp);
KIMI_WINAPI int64_t shim__strtoi64(const char *str, char **end, int32_t base);
KIMI_WINAPI uint64_t shim__strtoui64(const char *str, char **end, int32_t base);
KIMI_WINAPI int64_t shim__telli64(int32_t fd);
KIMI_WINAPI void shim__tzset(void);
KIMI_WINAPI int32_t shim__umask(int32_t mask);
KIMI_WINAPI int32_t shim__vscprintf(const char *fmt, char *va);
KIMI_WINAPI double shim_ldexp(double value, int32_t exp);
KIMI_WINAPI void shim_longjmp(void *buf, int32_t value);
KIMI_WINAPI void *shim_memchr(const void *s, int32_t c, w32_size n);
KIMI_WINAPI int32_t shim_rand(void);
KIMI_WINAPI void shim_srand(uint32_t seed);
KIMI_WINAPI char *shim_strtok(char *s, const char *delim);
KIMI_WINAPI w32_handle shim_WSASocketA(int32_t af, int32_t type, int32_t proto, const void *info, const void *group, w32_dword flags);
KIMI_WINAPI void *shim_gethostbyaddr(const void *addr, int32_t len, int32_t type);
KIMI_WINAPI int32_t shim_getnameinfo(const void *sa, int32_t salen, char *host, w32_dword hostlen, char *serv, w32_dword servlen, int32_t flags);
KIMI_WINAPI int32_t shim_WSAAddressToStringA(const void *sa, w32_dword salen, const void *info, char *text, w32_dword *textlen);
int32_t kimi_do_sscanf(char *args);
void kimi_stub_sscanf(void);
/* --------------------------------------------- kernel32 wave 2 (ext5) */
KIMI_WINAPI w32_bool shim_SetCurrentDirectoryW(const uint16_t *path);
KIMI_WINAPI w32_bool shim_SetEnvironmentVariableW(const uint16_t *name,
                                                  const uint16_t *value);
KIMI_WINAPI w32_bool shim_SetFileAttributesW(const uint16_t *path, w32_dword attr);
KIMI_WINAPI w32_bool shim_GetDiskFreeSpaceW(const uint16_t *root,
                                            w32_dword *sectors,
                                            w32_dword *bytes,
                                            w32_dword *free_clusters,
                                            w32_dword *total_clusters);
KIMI_WINAPI w32_dword shim_GetTimeZoneInformation(void *info);
KIMI_WINAPI w32_bool shim_SystemTimeToTzSpecificLocalTime(const void *tz_info,
                                                          const void *utc,
                                                          void *local_out);
KIMI_WINAPI w32_bool shim_EnumSystemLocalesW(void *callback, w32_dword flags);
KIMI_WINAPI int32_t shim_LCMapStringW(w32_dword locale, w32_dword flags,
                                      const uint16_t *src, int32_t srclen,
                                      uint16_t *dst, int32_t dstlen);
KIMI_WINAPI w32_dword shim_HeapCompact(w32_handle heap, w32_dword flags);
KIMI_WINAPI void *shim_InterlockedPushEntrySList(void *header, void *entry);
KIMI_WINAPI void *shim_InterlockedFlushSList(void *header);
KIMI_WINAPI w32_bool shim_UnlockFileEx(w32_handle h, w32_dword reserved,
                                       w32_dword low, w32_dword high,
                                       void *overlapped);
KIMI_WINAPI w32_bool shim_GetFileInformationByHandleEx(w32_handle h, int32_t klass,
                                                       void *buf, w32_dword size);
KIMI_WINAPI w32_bool shim_SetFileInformationByHandle(w32_handle h, int32_t klass,
                                                     void *buf, w32_dword size);
KIMI_WINAPI w32_dword shim_GetFinalPathNameByHandleW(w32_handle h, uint16_t *buf,
                                                     w32_dword buflen,
                                                     w32_dword flags);
KIMI_WINAPI w32_dword shim_ResumeThread(w32_handle thread);
KIMI_WINAPI void shim_FreeLibraryAndExitThread(w32_handle module, w32_dword code);
KIMI_WINAPI w32_dword shim_FlsAlloc(void *callback);
KIMI_WINAPI void *shim_FlsGetValue(w32_dword index);
KIMI_WINAPI w32_bool shim_FlsSetValue(w32_dword index, void *value);
KIMI_WINAPI w32_bool shim_FlsFree(w32_dword index);
KIMI_WINAPI void shim_WakeByAddressSingle(void *addr);
KIMI_WINAPI void shim_WakeByAddressAll(void *addr);
KIMI_WINAPI w32_bool shim_WaitOnAddress(void *addr, void *compare,
                                        size_t size, w32_dword millis);
KIMI_WINAPI w32_bool shim_SwitchToThread(void);
KIMI_WINAPI w32_bool shim_SetThreadStackGuarantee(w32_dword *bytes);
KIMI_WINAPI w32_bool shim_InitializeProcThreadAttributeList(void *list,
                                                            w32_dword count,
                                                            w32_dword flags,
                                                            size_t *size);
KIMI_WINAPI w32_bool shim_UpdateProcThreadAttribute(void *list, w32_dword flags,
                                                    size_t attr, void *value,
                                                    size_t size, void *prev,
                                                    size_t *ret);
KIMI_WINAPI void shim_DeleteProcThreadAttributeList(void *list);
KIMI_WINAPI void *shim_AddVectoredExceptionHandler(w32_dword first, void *handler);
KIMI_WINAPI w32_dword shim_RemoveVectoredExceptionHandler(void *handle);
KIMI_WINAPI w32_handle shim_CreateWaitableTimerExW(void *sa, const uint16_t *name,
                                                   w32_dword flags, w32_dword access);
KIMI_WINAPI w32_bool shim_SetWaitableTimer(w32_handle timer, const void *due,
                                           w32_dword period, void *routine,
                                           void *arg, w32_bool resume);
KIMI_WINAPI w32_bool shim_ReadFileEx(w32_handle h, void *buf, w32_dword len,
                                     void *overlapped, void *completion);
KIMI_WINAPI w32_bool shim_WriteFileEx(w32_handle h, const void *buf, w32_dword len,
                                      void *overlapped, void *completion);
KIMI_WINAPI w32_handle shim_CreateNamedPipeW(const uint16_t *name, w32_dword open_mode,
                                             w32_dword pipe_mode, w32_dword max_inst,
                                             w32_dword out_size, w32_dword in_size,
                                             w32_dword timeout, void *sa);
KIMI_WINAPI w32_bool shim_CreateProcessW(const uint16_t *app, uint16_t *cmdline,
                                         void *proc_sa, void *thread_sa,
                                         w32_bool inherit, w32_dword flags,
                                         void *env, const uint16_t *dir,
                                         void *startup, void *info);
KIMI_WINAPI w32_bool shim_ProcessPrng(void *data, size_t len);
KIMI_WINAPI w32_bool shim_GetUserProfileDirectoryW(w32_handle token,
                                                   uint16_t *buf, w32_dword *len);
KIMI_WINAPI int32_t shim__lock_file(void *stream);
KIMI_WINAPI int32_t shim__unlock_file(void *stream);
KIMI_WINAPI int32_t shim_rand_s(w32_dword *out);
KIMI_WINAPI void shim__wassert(const uint16_t *expr, const uint16_t *file,
                               w32_dword line);
KIMI_WINAPI int64_t shim__mkgmtime64(void *tout);
KIMI_WINAPI w32_size shim_wcrtomb(char *s, uint16_t wc, void *ps);
KIMI_WINAPI w32_size shim_mbrtowc(uint16_t *pwc, const char *s, w32_size n,
                                  void *ps);
KIMI_WINAPI int32_t shim__seh_filter_dll(w32_dword code, void *info);
KIMI_WINAPI char ***shim___p__environ(void);
KIMI_WINAPI uint16_t ***shim___p__wenviron(void);
KIMI_WINAPI int32_t shim___stdio_common_vsscanf(uint64_t options,
                                                const char *buf, w32_size len,
                                                const char *fmt, void *locale,
                                                char *va);
KIMI_WINAPI int32_t shim___stdio_common_vsprintf_s(uint64_t options, char *buf,
                                                   w32_size bufsz,
                                                   const char *fmt,
                                                   void *locale, char *va);
KIMI_WINAPI int shim__stat64i32(const char *path, void *out);
KIMI_WINAPI int shim__fstat64i32(int32_t fd, void *out);
KIMI_WINAPI w32_handle shim_CreateSemaphoreA(void *attrs,
                                             w32_dword initial,
                                             w32_dword max,
                                             const char *name);
KIMI_WINAPI w32_bool shim_VirtualLock(void *addr, size_t len);
KIMI_WINAPI w32_bool shim_VirtualUnlock(void *addr, size_t len);
/* corpus round: thread inspection, fibres, legacy lookups, _stat64, libm */
KIMI_WINAPI w32_bool shim_GetHandleInformation(w32_handle h, w32_dword *flags);
KIMI_WINAPI w32_bool shim_GetThreadContext(w32_handle h, void *context);
KIMI_WINAPI w32_bool shim_SetThreadContext(w32_handle h, const void *context);
KIMI_WINAPI w32_dword shim_GetThreadPriority(w32_handle h);
KIMI_WINAPI w32_bool shim_SetThreadPriority(w32_handle h, w32_dword priority);
KIMI_WINAPI w32_dword shim_SuspendThread(w32_handle h);
KIMI_WINAPI w32_bool shim_SetProcessAffinityMask(w32_handle process, w32_ptr mask);
KIMI_WINAPI void *shim_ConvertThreadToFiberEx(void *param, w32_dword flags);
KIMI_WINAPI void *shim_CreateFiberEx(w32_ptr commit, w32_ptr reserve,
                                     w32_dword flags, void *start, void *param);
KIMI_WINAPI void shim_SwitchToFiber(void *fiber);
KIMI_WINAPI w32_bool shim_ConvertFiberToThread(void);
KIMI_WINAPI void shim_DeleteFiber(void *fiber);
KIMI_WINAPI int shim__stat64(const char *path, void *buf);
KIMI_WINAPI void *shim_ws2_gethostbyname(const char *name);
KIMI_WINAPI void *shim_ws2_gethostbyaddr(const void *addr, int len, int type);
KIMI_WINAPI void *shim_ws2_getservbyname(const char *name, const char *proto);
KIMI_WINAPI void *shim_ws2_getservbyport(int port, const char *proto);
KIMI_WINAPI double shim_math_acos(double x);
KIMI_WINAPI double shim_math_acosh(double x);
KIMI_WINAPI double shim_math_asin(double x);
KIMI_WINAPI double shim_math_asinh(double x);
KIMI_WINAPI double shim_math_atan(double x);
KIMI_WINAPI double shim_math_atan2(double y, double x);
KIMI_WINAPI double shim_math_atanh(double x);
KIMI_WINAPI double shim_math_cbrt(double x);
KIMI_WINAPI double shim_math_cos(double x);
KIMI_WINAPI double shim_math_cosh(double x);
KIMI_WINAPI double shim_math_erf(double x);
KIMI_WINAPI double shim_math_erfc(double x);
KIMI_WINAPI double shim_math_exp(double x);
KIMI_WINAPI double shim_math_exp2(double x);
KIMI_WINAPI double shim_math_expm1(double x);
KIMI_WINAPI double shim_math_fdim(double x, double y);
KIMI_WINAPI double shim_math_floor(double x);
KIMI_WINAPI double shim_math_fma(double x, double y, double z);
KIMI_WINAPI double shim_math_fmax(double x, double y);
KIMI_WINAPI double shim_math_fmin(double x, double y);
KIMI_WINAPI double shim_math_fmod(double x, double y);
KIMI_WINAPI double shim_math_frexp(double x, int *e);
KIMI_WINAPI double shim_math_hypot(double x, double y);
KIMI_WINAPI double shim_math_log(double x);
KIMI_WINAPI double shim_math_log10(double x);
KIMI_WINAPI double shim_math_log1p(double x);
KIMI_WINAPI double shim_math_log2(double x);
KIMI_WINAPI double shim_math_logb(double x);
KIMI_WINAPI double shim_math_modf(double x, double *ip);
KIMI_WINAPI double shim_math_nearbyint(double x);
KIMI_WINAPI double shim_math_nextafter(double x, double y);
KIMI_WINAPI double shim_math_pow(double x, double y);
KIMI_WINAPI double shim_math_remainder(double x, double y);
KIMI_WINAPI double shim_math_round(double x);
KIMI_WINAPI double shim_math_sin(double x);
KIMI_WINAPI double shim_math_sinh(double x);
KIMI_WINAPI double shim_math_sqrt(double x);
KIMI_WINAPI double shim_math_tan(double x);
KIMI_WINAPI double shim_math_tanh(double x);
KIMI_WINAPI double shim_math_tgamma(double x);
KIMI_WINAPI double shim_math__j0(double x);
KIMI_WINAPI double shim_math__j1(double x);
KIMI_WINAPI double shim_math__jn(int n, double x);
KIMI_WINAPI double shim_math__y0(double x);
KIMI_WINAPI double shim_math__y1(double x);
KIMI_WINAPI double shim_math__yn(int n, double x);
KIMI_WINAPI w32_bool shim_TerminateThread(w32_handle thread, w32_dword exit_code);
KIMI_WINAPI int32_t shim__lseek(int32_t fd, int32_t off, int32_t whence);
KIMI_WINAPI int32_t shim__kbhit(void);
#endif /* KIMI_WIN32_SHIMS_H */

