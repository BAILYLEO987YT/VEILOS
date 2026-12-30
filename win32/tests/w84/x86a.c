/* W84: a 32-bit program (win32/wow64): calls with and without structures,
 * callbacks, a window, threads, thread-local storage, exceptions. */
#define COBJMACROS
#include <windows.h>
#include <shlobj.h>
#include <propsys.h>
static HANDLE out;
static int failed;
static void say(const char *f, ...) {
    char b[300];
    va_list a;
    DWORD n;
    va_start(a, f);
    n = wvsprintfA(b, f, a);
    va_end(a);
    b[n++] = '\n';
    WriteFile(out, b, n, &n, 0);
}
static void check(int ok, const char *what) {
    if (!ok) { failed++; say("x86a: WRONG %s (error %d)", what, GetLastError()); }
}
static DWORD WINAPI thread(void *p) { TlsSetValue(*(DWORD *)p, (void *)7); return 41 + (DWORD)TlsGetValue(*(DWORD *)p) - 6; }
static int created, painted, sent;
static LRESULT CALLBACK proc(HWND h, UINT m, WPARAM w, LPARAM l) {
    if (m == WM_CREATE) { CREATESTRUCTA *c = (void *)l; created = c->lpCreateParams == (void *)0x1234567 && c->cx == 300 && !lstrcmpA(c->lpszName, "x86a"); }
    if (m == WM_PAINT) { PAINTSTRUCT p; HDC d = BeginPaint(h, &p); painted = d != 0 && GetWindowLongA(h, GWL_WNDPROC) == (LONG)proc; EndPaint(h, &p); return 0; }
    if (m == WM_COPYDATA) { COPYDATASTRUCT *c = (void *)l; sent = c->dwData == 5 && c->cbData == 3 && ((char *)c->lpData)[1] == 'b'; return 99; }
    return DefWindowProcA(h, m, w, l);
}
static BOOL CALLBACK count(HWND h, LPARAM l) { (*(int *)l)++; return h != 0; }
/* A class of the program's own made out of a rich edit control's, as Delphi's
 * controls are: the control's messages pass through the program's procedure. */
static WNDPROC rich;
static LRESULT CALLBACK over_rich(HWND h, UINT m, WPARAM w, LPARAM l) { return CallWindowProcW(rich, h, m, w, l); }
struct stream { DWORD_PTR cookie; DWORD error; DWORD (CALLBACK *read)(DWORD_PTR, BYTE *, LONG, LONG *); };
static DWORD CALLBACK stream_in(DWORD_PTR cookie, BYTE *to, LONG n, LONG *done) {
    int *left = (int *)cookie;
    *done = 0;
    if (*left && n >= 6) { lstrcpynA((char *)to, "hello", 6); *done = 5; *left = 0; }
    return 0;
}
/* A shortcut with an AppUserModel.ID, as Inno Setup makes them: written, and
 * read back by another object. */
static const GUID link_class = {0x00021401, 0, 0, {0xC0, 0, 0, 0, 0, 0, 0, 0x46}}, link_w = {0x000214F9, 0, 0, {0xC0, 0, 0, 0, 0, 0, 0, 0x46}},
    persist_file = {0x0000010B, 0, 0, {0xC0, 0, 0, 0, 0, 0, 0, 0x46}},
    property_store = {0x886D8EEB, 0x8CF2, 0x4446, {0x8D, 0x02, 0xCD, 0xBA, 0x1D, 0xBD, 0xCF, 0x99}};
static const PROPERTYKEY app_id = {{0x9F4C2855, 0x9F79, 0x4B39, {0xA8, 0xD0, 0xE1, 0xD4, 0x2D, 0xE1, 0xD5, 0xF3}}, 5},
    no_pin = {{0x9F4C2855, 0x9F79, 0x4B39, {0xA8, 0xD0, 0xE1, 0xD4, 0x2D, 0xE1, 0xD5, 0xF3}}, 9};
static void shortcut(void) {
    static WCHAR name[300];
    int round;
    GetTempPathW(260, name);
    lstrcatW(name, L"x86a.lnk");
    CoInitialize(0);
    for (round = 0; round < 2; round++) {
        IShellLinkW *l = 0;
        IPersistFile *f = 0;
        IPropertyStore *s = 0;
        PROPVARIANT v = {0};
        WCHAR path[260] = {0};
        DWORD n = 0;
        check(CoCreateInstance(&link_class, 0, CLSCTX_INPROC_SERVER, &link_w, (void **)&l) == S_OK && l, "shell link");
        check(IShellLinkW_QueryInterface(l, &persist_file, (void **)&f) == S_OK && f, "IPersistFile");
        check(IShellLinkW_QueryInterface(l, &property_store, (void **)&s) == S_OK && s, "IPropertyStore");
        if (!l || !f || !s) return;
        if (!round) {
            IShellLinkW_SetPath(l, L"C:\\tests\\x86a.exe");
            v.vt = VT_BSTR;
            v.bstrVal = SysAllocString(L"Veilos.Test.App");
            check(IPropertyStore_SetValue(s, &app_id, &v) == S_OK, "SetValue, text");
            PropVariantClear(&v);
            v.vt = VT_BOOL;
            v.boolVal = VARIANT_TRUE;
            check(IPropertyStore_SetValue(s, &no_pin, &v) == S_OK && IPropertyStore_Commit(s) == S_OK, "SetValue, BOOL");
            check(IPersistFile_Save(f, name, TRUE) == S_OK, "Save");
        } else {
            check(IPersistFile_Load(f, name, 0) == S_OK, "Load");
            check(IShellLinkW_GetPath(l, path, 260, 0, 0) == S_OK && !lstrcmpiW(path, L"C:\\tests\\x86a.exe"), "GetPath");
            check(IPropertyStore_GetCount(s, &n) == S_OK && n == 2, "GetCount");
            check(IPropertyStore_GetValue(s, &app_id, &v) == S_OK && v.vt == VT_LPWSTR && !lstrcmpW(v.pwszVal, L"Veilos.Test.App"), "GetValue, text");
            PropVariantClear(&v);
            check(IPropertyStore_GetValue(s, &no_pin, &v) == S_OK && v.vt == VT_BOOL && v.boolVal == VARIANT_TRUE, "GetValue, BOOL");
        }
        IPropertyStore_Release(s);
        IPersistFile_Release(f);
        check(IShellLinkW_Release(l) == 0, "Release");
    }
    DeleteFileW(name);
}
/* An SEH frame by hand: fs:[0]. */
struct frame { struct frame *next; void *handler; void *esp, *ebp, *eip; };
static DWORD seen, seen_at, unwound;
static EXCEPTION_DISPOSITION __cdecl handler(EXCEPTION_RECORD *r, void *f, CONTEXT *c, void *d) {
    struct frame *fr = f;
    if (r->ExceptionFlags & 6) { unwound++; return ExceptionContinueSearch; }
    seen = r->ExceptionCode;
    seen_at = r->NumberParameters ? r->ExceptionInformation[r->NumberParameters - 1] : 0;
    c->Eip = (DWORD)fr->eip;
    c->Esp = (DWORD)fr->esp;
    c->Ebp = (DWORD)fr->ebp;
    return ExceptionContinueExecution;
}
static __attribute__((noinline)) void guarded(int how) {
    struct frame f;
    f.handler = handler;
    __asm__ volatile(
        "movl %%fs:0, %%eax; movl %%eax, (%0); movl %%esp, 8(%0); movl %%ebp, 12(%0); movl $1f, 16(%0); movl %0, %%fs:0;"
        "cmpl $0, %1; jne 2f; movl $0x10, %%eax; movl (%%eax), %%eax; jmp 1f;"
        "2: pushl $0; pushl $0; pushl $0; pushl $0xE0001234; call _RaiseException@16;"
        "1: "
        : : "b"(&f), "S"(how) : "eax", "ecx", "edx", "edi", "memory", "cc");
    __asm__ volatile("movl %0, %%fs:0" : : "r"(f.next));
}
void start(void) {
    OSVERSIONINFOA v = {sizeof v};
    char b[200];
    WCHAR w[100];
    DWORD id, code = 0, slot = TlsAlloc();
    HANDLE t, m;
    WNDCLASSA c = {0};
    HWND h;
    MSG msg;
    int windows = 0, i;
    BOOL wow = 0;
    COPYDATASTRUCT cd = {5, 3, "abc"};
    LARGE_INTEGER size;
    MEMORY_BASIC_INFORMATION mbi;
    STARTUPINFOA si = {sizeof si};
    PROCESS_INFORMATION pi;
    out = GetStdHandle(STD_OUTPUT_HANDLE);
    say("x86a: runs, %d-bit pointers", sizeof(void *) * 8);
    check(GetVersionExA(&v) && v.dwMajorVersion >= 6, "version");
    check(wsprintfW(w, L"%s %I64d %d", L"q", 0x100000000ll, -5) == 15 && !lstrcmpW(w, L"q 4294967296 -5"), "wsprintfW");
    check(IsWow64Process(GetCurrentProcess(), &wow) && wow, "IsWow64Process");
    check(GetModuleHandleA(0) == (HMODULE)0x400000, "GetModuleHandle");
    check(GetModuleFileNameA(0, b, 200) > 8 && !lstrcmpiA(b + lstrlenA(b) - 8, "x86a.exe"), b);
    check(GetProcAddress(GetModuleHandleA("kernel32"), "Sleep") == (FARPROC)GetProcAddress(LoadLibraryA("C:\\SysWOW64\\KERNEL32.dll"), "Sleep"), "GetProcAddress");
    check(VirtualQuery(start, &mbi, sizeof mbi) == sizeof mbi && mbi.AllocationBase == (void *)0x400000 && mbi.State == MEM_COMMIT, "VirtualQuery");
    t = CreateThread(0, 0, thread, &slot, 0, &id);
    check(t && WaitForSingleObject(t, 10000) == 0 && GetExitCodeThread(t, &code) && code == 42, "thread");
    m = CreateFileA(b, GENERIC_READ, 1, 0, 3, 0, 0);
    check(m != INVALID_HANDLE_VALUE && GetFileSizeEx(m, &size) && size.QuadPart > 1000 && size.QuadPart < 1000000, "file");
    CloseHandle(m);
    guarded(0);
    check(seen == 0xC0000005 && seen_at == 0x10, "access violation");
    guarded(1);
    check(seen == 0xE0001234, "RaiseException");
    c.lpfnWndProc = proc;
    c.hInstance = GetModuleHandleA(0);
    c.lpszClassName = "x86a";
    c.hbrBackground = (HBRUSH)6;
    check(RegisterClassA(&c), "RegisterClass");
    h = CreateWindowExA(0, "x86a", "x86a", WS_OVERLAPPEDWINDOW | WS_VISIBLE, 50, 60, 300, 200, 0, 0, c.hInstance, (void *)0x1234567);
    check(h && created, "WM_CREATE");
    for (i = 0; i < 100 && !painted; i++) { while (PeekMessageA(&msg, 0, 0, 0, 1)) DispatchMessageA(&msg); Sleep(10); }
    check(painted, "WM_PAINT");
    check(SendMessageA(h, WM_COPYDATA, 0, (LPARAM)&cd) == 99 && sent, "WM_COPYDATA");
    check(EnumThreadWindows(GetCurrentThreadId(), count, (LPARAM)&windows) && windows >= 1, "EnumThreadWindows");
    LoadLibraryA("riched20.dll");
    {
        WNDCLASSW r;
        int left = 1;
        struct stream in = {(DWORD_PTR)&left, 0, stream_in};
        HWND e;
        check(GetClassInfoW(0, L"RichEdit20W", &r), "rich edit class");
        rich = r.lpfnWndProc;
        r.lpfnWndProc = over_rich;
        r.hInstance = c.hInstance;
        r.lpszClassName = L"x86a-rich";
        check(RegisterClassW(&r), "class made out of it");
        e = CreateWindowExW(0, L"x86a-rich", L"", WS_CHILD | ES_MULTILINE, 0, 0, 100, 50, h, 0, c.hInstance, 0);
        SendMessageW(e, WM_USER + 73, 1, (LPARAM)&in); /* EM_STREAMIN, SF_TEXT */
        check(GetWindowTextW(e, w, 100) == 5 && !lstrcmpW(w, L"hello"), "EM_STREAMIN");
    }
    shortcut();
    DestroyWindow(h);
    check(CreateProcessA(0, "C:\\tests\\w1test.exe", 0, 0, 0, 0, 0, 0, &si, &pi) && WaitForSingleObject(pi.hProcess, 20000) == 0 && GetExitCodeProcess(pi.hProcess, &code), "CreateProcess");
    say(failed ? "x86a: %d wrong" : "x86a: all passed", failed);
    ExitProcess(failed);
}
