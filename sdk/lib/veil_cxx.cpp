// What C++ apps need beyond veil_libc.c: new and delete, and what the
// compiler calls by itself. `veilpack build` adds it when the app has a .cpp
// file. No exceptions, RTTI or C++ library (sdk/docs/c-and-cpp.md).
#include <stddef.h>
#include <stdio.h>
#include <stdlib.h>

static void *take(size_t n) {
    void *p = malloc(n);
    if (!p) {
        printf("new: no memory for %zu bytes\n", n);
        abort();
    }
    return p;
}

void *operator new(size_t n) { return take(n); }
void *operator new[](size_t n) { return take(n); }
void operator delete(void *p) noexcept { free(p); }
void operator delete[](void *p) noexcept { free(p); }
void operator delete(void *p, size_t) noexcept { free(p); }
void operator delete[](void *p, size_t) noexcept { free(p); }

extern "C" {
// Destructors of static objects: never run, the app's memory just goes.
int atexit(void (*)(void)) { return 0; }
int _purecall(void) {
    printf("a pure virtual function was called\n");
    abort();
}
}
