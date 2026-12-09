/* locks.c - SRW locks, condition variable, recursive critical section. */
#include <windows.h>
#include <stdio.h>

int main(void)
{
    SRWLOCK lock = SRWLOCK_INIT;
    CONDITION_VARIABLE cv = CONDITION_VARIABLE_INIT;
    CRITICAL_SECTION cs;
    BOOL shared_while_exclusive;
    BOOL exclusive_while_shared;
    DWORD sleep_result;

    AcquireSRWLockExclusive(&lock);
    shared_while_exclusive = TryAcquireSRWLockShared(&lock);
    ReleaseSRWLockExclusive(&lock);

    AcquireSRWLockShared(&lock);
    AcquireSRWLockShared(&lock);
    exclusive_while_shared = TryAcquireSRWLockExclusive(&lock);
    ReleaseSRWLockShared(&lock);
    ReleaseSRWLockShared(&lock);

    printf("srw=%s,%s,%s\n",
           shared_while_exclusive == FALSE ? "ok" : "bad",
           exclusive_while_shared == FALSE ? "ok" : "bad",
           TryAcquireSRWLockExclusive(&lock) == TRUE ? "ok" : "bad");
    ReleaseSRWLockExclusive(&lock);

    InitializeCriticalSection(&cs);
    EnterCriticalSection(&cs);
    EnterCriticalSection(&cs);
    printf("cs_try=%s\n", TryEnterCriticalSection(&cs) == TRUE ? "ok" : "bad");
    LeaveCriticalSection(&cs);
    LeaveCriticalSection(&cs);
    LeaveCriticalSection(&cs);

    EnterCriticalSection(&cs);
    sleep_result = SleepConditionVariableCS(&cv, &cs, 0);
    LeaveCriticalSection(&cs);
    WakeAllConditionVariable(&cv);
    DeleteCriticalSection(&cs);
    printf("cv=%s\n", sleep_result == 0 ? "ok" : "bad");
    return 0;
}