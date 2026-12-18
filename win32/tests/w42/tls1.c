// A DLL with TLS loaded by LoadLibrary (WIN32_DESIGN.md, the loader's
// TLS): its TLS slot on this thread must hold a copy of its TLS data, so
// its C++ runtime's thread-safe statics get set up. tls1dll.dll is built
// like NVIDIA's DLLs (static runtime); NVIDIA's shader compiler crashed on a
// static mutex that was never set up.
#include <windows.h>
#include <stdio.h>

typedef void (*TlsInfo)(unsigned long *, void **, int *);
typedef int (*UseStatic)(void);

int main(void) {
    HMODULE dll;
    TlsInfo info;
    UseStatic use;
    unsigned long index = 0;
    void *block = NULL;
    int epoch = 0, made;
    setvbuf(stdout, NULL, _IONBF, 0);
    dll = LoadLibraryW(L"C:\\tests\\tls1dll.dll");
    if (!dll) dll = LoadLibraryW(L"tls1dll.dll");
    printf("tls1: LoadLibrary -> %s\n", dll ? "loaded" : "failed");
    if (!dll) return 1;
    info = (TlsInfo)GetProcAddress(dll, "tls_info");
    use = (UseStatic)GetProcAddress(dll, "use_static");
    if (!info || !use) return 1;
    info(&index, &block, &epoch);
    printf("tls1: TLS index %lu, block %s, epoch %#x (%s)\n", index, block ? "there" : "missing", (unsigned)epoch,
        epoch == (int)0x80000000 ? "INT_MIN, as copied from the DLL" : "not the DLL's starting value");
    made = use();
    printf("tls1: static set up -> %d\n", made);
    info(&index, &block, &epoch);
    printf("tls1: epoch after %#x\n", (unsigned)epoch);
    printf("tls1: %s\n", block && made == 1 ? "pass" : "fail");
    return 0;
}
