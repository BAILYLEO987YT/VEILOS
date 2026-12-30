// A DLL in a folder of its own that needs the one beside it, by number, as a
// Node add-on does (VS Code's sign-in): LoadLibraryEx is given its full path
// with LOAD_WITH_ALTERED_SEARCH_PATH. Each way to write the path is tried in a
// process of its own, since a DLL stays loaded once it's found.
// No C runtime of its own and no SDK, so it builds anywhere with clang (build.sh).
typedef unsigned U32;
typedef unsigned short W;
typedef void *H;
#define IMP __declspec(dllimport)
#ifdef INNER
__declspec(dllexport) int inner(void) { return 42; }
#elif defined OUTER
IMP int inner(void);
__declspec(dllexport) int outer(void) { return inner() + 1; }
#else
IMP H GetStdHandle(U32);
IMP int WriteFile(H, const void *, U32, U32 *, void *);
IMP void ExitProcess(U32);
IMP H LoadLibraryExW(const W *, H, U32);
IMP void *GetProcAddress(H, const char *);
IMP int SetDefaultDllDirectories(U32);
IMP W *GetCommandLineW(void);
IMP U32 GetModuleFileNameW(H, W *, U32);
IMP int CreateProcessW(const W *, W *, void *, void *, int, U32, void *, const W *, void *, void *);
IMP U32 WaitForSingleObject(H, U32);
IMP int GetExitCodeProcess(H, U32 *);

static void out(const char *s) {
    U32 n = 0, w;
    while (s[n]) n++;
    WriteFile(GetStdHandle((U32)-11), s, n, &w, 0);
}

static const struct { const char *what; const W *path; int narrowed; } T[] = {
    {"C:\\ and the usual folders", L"C:\\tests\\beside\\outer.dll", 0},
    {"\\\\?\\C:\\ and the usual folders", L"\\\\?\\C:\\tests\\beside\\outer.dll", 0},
    {"C:\\ and only the system's folder", L"C:\\tests\\beside\\outer.dll", 1},
    {"\\\\?\\C:\\ and only the system's folder", L"\\\\?\\C:\\tests\\beside\\outer.dll", 1},
};

static U32 one(int i) {
    if (T[i].narrowed && !SetDefaultDllDirectories(0x800)) return 1;
    H m = LoadLibraryExW(T[i].path, 0, 8);
    if (!m) return 2;
    int (*outer)(void) = (int (*)(void))GetProcAddress(m, "outer");
    return outer ? (U32)outer() : 3;
}

void start(void) {
    W *a = GetCommandLineW();
    U32 n = 0;
    while (a[n]) n++;
    if (n > 1 && a[n - 2] == '#') ExitProcess(one(a[n - 1] - '0'));
    int failed = 0;
    for (int i = 0; i < 4; i++) {
        static W self[300];
        W line[] = L"x #0";
        static U32 info[26] = {104};
        struct { H process, thread; U32 pid, tid; } p;
        U32 code = 0;
        line[3] = (W)('0' + i);
        GetModuleFileNameW(0, self, 300);
        int ok = CreateProcessW(self, line, 0, 0, 0, 0, 0, 0, info, &p) && !WaitForSingleObject(p.process, 20000)
            && GetExitCodeProcess(p.process, &code) && code == 43;
        out(ok ? "  ok    " : "  FAILED "), out(T[i].what), out("\n");
        failed |= !ok;
    }
    out(failed ? "beside1: failed\n" : "beside1: all passed\n");
    ExitProcess((U32)failed);
}
#endif
