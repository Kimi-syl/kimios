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
    X(kernel32, GetSystemTimeAsFileTime, shim_GetSystemTimeAsFileTime) \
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
    X(cryptoapi, CryptGetHashParam, shim_CryptGetHashParam)    \
    X(iphlpapi, if_nametoindex, shim_if_nametoindex)           \
    X(sspicli, InitSecurityInterfaceW, shim_InitSecurityInterfaceW)

/* Ordinal exports.  These entries are also consulted by name lookup, so a
 * binary that imports an ordinal and one that imports the same function by
 * name both resolve.  ws2_32's ordinals 1..23 are the classic BSD socket set;
 * 57/111/112/115/116/151 are the other ordinals Microsoft's curl.exe imports.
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
KIMI_WINAPI int32_t shim_BCryptGenRandom(void *algorithm, uint8_t *buffer, uint32_t length,
                                         uint32_t flags);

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
KIMI_UNSUP_PROTOS(CryptAcquireContextW, w32_bool)
KIMI_UNSUP_PROTOS(CryptDestroyHash, w32_bool)
KIMI_UNSUP_PROTOS(CryptCreateHash, w32_bool)
KIMI_UNSUP_PROTOS(CryptHashData, w32_bool)
KIMI_UNSUP_PROTOS(CryptReleaseContext, w32_bool)
KIMI_UNSUP_PROTOS(CryptGetHashParam, w32_bool)
KIMI_UNSUP_PROTOS(if_nametoindex, w32_dword)
KIMI_UNSUP_PROTOS(InitSecurityInterfaceW, void *)
#undef KIMI_UNSUP_PROTOS

#endif /* KIMI_WIN32_SHIMS_H */