// tls1.exe's DLL: built like NVIDIA's DLLs (static C++ runtime), it has a
// TLS directory (the runtime's thread-safe statics keep a per-thread epoch
// there) and a function-local static with a constructor, set up on first
// use.
#include <windows.h>
#include <intrin.h>

extern "C" unsigned long _tls_index;
extern "C" __declspec(thread) int _Init_thread_epoch;

struct Counter {
    DWORD made;
    Counter() : made(GetCurrentThreadId()) {}
};

static Counter &shared() {
    static Counter c;
    return c;
}

// This thread's TLS slot for the DLL: the index, whether the block is there,
// and the runtime's epoch in it (INT_MIN until a static is set up).
extern "C" __declspec(dllexport) void tls_info(unsigned long *index, void **block, int *epoch) {
    void **array = (void **)__readgsqword(0x58);
    *index = _tls_index;
    *block = array ? array[_tls_index] : nullptr;
    *epoch = *block ? _Init_thread_epoch : 0;
}

// The static's constructor ran (it noted this thread): 1.
extern "C" __declspec(dllexport) int use_static() {
    return shared().made == GetCurrentThreadId();
}
