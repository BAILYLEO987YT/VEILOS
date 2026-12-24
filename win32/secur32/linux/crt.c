/* What secur32.dll takes from the C runtime's startup library (msvcrt.lib)
 * when it's built without the Windows SDK (build_linux.sh): the entry point,
 * the TLS directory, the stack probe and the stack cookie. Everything else
 * is imported from VEILOS's own DLLs. */
typedef int BOOL; typedef unsigned long DWORD; typedef unsigned long long U64;
typedef void (*PVFV)(void); typedef int (*PIFV)(void);
typedef void (*TLSCB)(void *, DWORD, void *);

int _fltused = 0x9875;
U64 __security_cookie = 0x00002B992DDFA232ull;

__declspec(dllimport) void GetSystemTimeAsFileTime(U64 *);
__declspec(dllimport) DWORD GetCurrentThreadId(void);
__declspec(dllimport) DWORD GetCurrentProcessId(void);
__declspec(dllimport) int QueryPerformanceCounter(U64 *);
__declspec(dllimport) __declspec(noreturn) void ExitProcess(unsigned);

void __security_check_cookie(U64 v);
__attribute__((naked)) void __security_check_cookie(U64 v) {
    __asm__("cmpq __security_cookie(%rip), %rcx\n jne 1f\n ret\n1: movl $0xC0000409, %ecx\n subq $40, %rsp\n call *__imp_ExitProcess(%rip)\n int3");
}
__attribute__((naked)) void __chkstk(void) {
    __asm__("movq %rax, %r10\n leaq 8(%rsp), %r11\n2: cmpq $0x1000, %r10\n jb 3f\n subq $0x1000, %r11\n testq %r11, (%r11)\n subq $0x1000, %r10\n jmp 2b\n3: subq %r10, %r11\n testq %r11, (%r11)\n ret");
}

DWORD _tls_index;
#pragma section(".tls", long, read, write)
#pragma section(".tls$ZZZ", long, read, write)
#pragma section(".CRT$XLA", long, read)
#pragma section(".CRT$XLZ", long, read)
#pragma section(".rdata$T", long, read)
#pragma section(".CRT$XIA", long, read)
#pragma section(".CRT$XIZ", long, read)
#pragma section(".CRT$XCA", long, read)
#pragma section(".CRT$XCZ", long, read)
__declspec(allocate(".tls")) char _tls_start = 0;
__declspec(allocate(".tls$ZZZ")) char _tls_end = 0;
__declspec(allocate(".CRT$XLA")) TLSCB __xl_a = 0;
__declspec(allocate(".CRT$XLZ")) TLSCB __xl_z = 0;
__declspec(allocate(".CRT$XIA")) PIFV __xi_a = 0;
__declspec(allocate(".CRT$XIZ")) PIFV __xi_z = 0;
__declspec(allocate(".CRT$XCA")) PVFV __xc_a = 0;
__declspec(allocate(".CRT$XCZ")) PVFV __xc_z = 0;
struct tlsdir { U64 start, end, index, callbacks; DWORD zero, chars; };
__declspec(allocate(".rdata$T")) const struct tlsdir _tls_used = {
    (U64)&_tls_start, (U64)&_tls_end, (U64)&_tls_index, (U64)(&__xl_a + 1), 0, 0};

BOOL _DllMainCRTStartup(void *dll, DWORD reason, void *reserved) {
    if (reason == 1) {
        U64 t, q = 0;
        GetSystemTimeAsFileTime(&t);
        QueryPerformanceCounter(&q);
        t ^= q << 17 ^ (U64)GetCurrentThreadId() << 32 ^ GetCurrentProcessId() ^ (U64)&t;
        t &= 0x0000FFFFFFFFFFFFull;
        if (t) __security_cookie = t;
        for (PIFV *f = &__xi_a; f < &__xi_z; f++) if (*f && (*f)()) return 0;
        for (PVFV *f = &__xc_a; f < &__xc_z; f++) if (*f) (*f)();
    }
    return 1;
}
