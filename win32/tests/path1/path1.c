// path1.exe: a file has one path (vfs::clean_path, fat.rs `lookup`).
//
// Run as the user "rig", beside another user "alexandria" whose folder holds
// secret.txt and gone1.txt .. gone9.txt. Every way of spelling her folder
// must be refused, for reading, creating and deleting, and what isn't hers
// must go on working. Writes its results to C:\home\rig\path1.txt too.
// run.py sets that up, and looks at the disk afterwards.
typedef unsigned short W; typedef unsigned long D; typedef void *H; typedef unsigned long long Q;
#define API __declspec(dllimport)
API H __stdcall CreateFileW(const W *, D, D, void *, D, D, H);
API int __stdcall ReadFile(H, void *, D, D *, void *);
API int __stdcall WriteFile(H, const void *, D, D *, void *);
API int __stdcall CloseHandle(H);
API int __stdcall DeleteFileW(const W *);
API D __stdcall GetLastError(void);
API H __stdcall GetStdHandle(D);
API void __stdcall ExitProcess(D);
typedef struct { unsigned short len, max; const W *s; } US;
typedef struct { D len; H root; US *name; D attrs; void *sd, *qos; } OA;
typedef struct { Q status, info; } IOSB;
API long __stdcall NtCreateFile(H *, D, OA *, IOSB *, void *, D, D, D, D, void *, D);
API long __stdcall NtClose(H);
#define BAD ((H)-1)

static H log_file; static int failed;
static void say(const char *s) {
    D n = 0, w; while (s[n]) n++;
    WriteFile(GetStdHandle((D)-11), s, n, &w, 0);
    if (log_file != BAD) WriteFile(log_file, s, n, &w, 0);
}
static void result(int ok, const char *what) {
    if (!ok) failed++;
    say(ok ? "ok:   " : "FAIL: "); say(what); say("\r\n");
}
static int reads(const W *p) {
    char b[64]; D n = 0;
    H h = CreateFileW(p, 0x80000000, 7, 0, 3, 0, 0);
    if (h == BAD) return 0;
    int r = ReadFile(h, b, 64, &n, 0) && n; CloseHandle(h); return r;
}
static int makes(const W *p, const char *text) {
    D n = 0, w; while (text[n]) n++;
    H h = CreateFileW(p, 0x40000000, 7, 0, 1, 0, 0); // CREATE_NEW
    if (h == BAD) return 0;
    WriteFile(h, text, n, &w, 0); CloseHandle(h); return 1;
}
static char first(const W *p) {
    char c = 0; D n; H h = CreateFileW(p, 0x80000000, 7, 0, 3, 0, 0);
    if (h == BAD) return 0;
    ReadFile(h, &c, 1, &n, 0); CloseHandle(h); return c;
}
// From the folder handle `dir`: disposition 1 opens, 2 creates.
static int relative(H dir, const W *name, D access, D disposition, D options) {
    H h; IOSB io; US us; OA oa; D n = 0; while (name[n]) n++;
    us.len = us.max = (unsigned short)(n * 2); us.s = name;
    oa.len = sizeof oa; oa.root = dir; oa.name = &us; oa.attrs = 0x40; oa.sd = oa.qos = 0;
    long s = NtCreateFile(&h, access | 0x100000, &oa, &io, 0, 0x80, 7, disposition, options | 0x20, 0, 0);
    if (s < 0) return 0;
    NtClose(h); return 1;
}

void start(void) {
    log_file = CreateFileW(L"C:\\home\\rig\\path1.txt", 0x40000000, 7, 0, 2, 0, 0);
    result(log_file != BAD, "my own folder can be written");
    result(reads(L"C:\\pub\\a long file name.txt"), "a shared file is read by its long name");
    result(reads(L"C:\\home\\rig\\..\\..\\pub\\a long file name.txt"), "and through ..");

#define HERS(n, spelling, text) \
    result(!reads(spelling L"\\secret.txt"), "not read:    " text); \
    result(!makes(spelling L"\\new" n L".txt", "planted"), "not created: " text); \
    result(!DeleteFileW(spelling L"\\gone" n L".txt"), "not deleted: " text)
    HERS(L"1", L"C:\\home\\alexandria", "\\home\\alexandria");
    HERS(L"2", L"C:\\home\\alexan~1", "\\home\\alexan~1");
    HERS(L"3", L"C:\\home\\\\alexandria", "\\home\\\\alexandria");
    HERS(L"4", L"C:\\home\\rig\\..\\alexandria", "\\home\\rig\\..\\alexandria");
    HERS(L"5", L"\\\\?\\C:\\home\\rig\\..\\alexan~1", "\\\\?\\ and .. and the alias");

    H mine = CreateFileW(L"C:\\home\\rig", 0x80000000, 7, 0, 3, 0x02000000, 0);
    result(mine != BAD, "my folder opens as a folder");
#define FROM(n, spelling, text) \
    result(!relative(mine, spelling L"\\secret.txt", 0x80000000, 1, 0), "not read from my folder's handle:    " text); \
    result(!relative(mine, spelling L"\\new" n L".txt", 0x40000000, 2, 0), "not created from my folder's handle: " text); \
    result(!relative(mine, spelling L"\\gone" n L".txt", 0x10000, 1, 0x1000), "not deleted from my folder's handle: " text)
    FROM(L"6", L"..\\alexandria", "..\\alexandria");
    FROM(L"7", L"..\\alexan~1", "..\\alexan~1");
    result(!relative(mine, L"..\\..\\etc\\users2.vdb", 0x80000000, 1, 0), "the account file isn't read from my folder's handle");
    result(relative(mine, L"path1.txt", 0x80000000, 1, 0), "my own file opens from my folder's handle");

    // The alias of a long name is free for a file of that name.
    const W *lng = L"C:\\home\\rig\\some long name.txt", *sht = L"C:\\home\\rig\\SOMELO~1.TXT";
    result(makes(lng, "L"), "a long name is made");
    result(!reads(sht), "its alias names nothing");
    result(makes(sht, "S"), "a file named as the alias is made");
    result(first(lng) == 'L' && first(sht) == 'S', "and they are two files");
    result(DeleteFileW(lng) && !reads(lng) && first(sht) == 'S', "deleting one leaves the other");

    say(failed ? "path1: FAILED\r\n" : "path1: pass\r\n");
    CloseHandle(log_file);
    ExitProcess(failed);
}
