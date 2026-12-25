// path1.exe: a file has one path (vfs::clean_path, fat.rs `lookup`), or on
// exFAT one owner whatever case it is spelt in (access.rs `Place`), and a
// handle opened to read doesn't delete, rename or date what it reads.
//
// Run as the user "rig", beside another user "alexandria" whose folder holds
// secret.txt and gone1.txt .. gone9.txt. Every way of spelling her folder
// must be refused, for reading, creating and deleting, and what isn't hers
// must go on working. So must every other way to change, delete or list what
// isn't mine: handles with "all I may have", replacing, emptying, deleting on
// closing, watching. Writes its results to C:\home\rig\path1.txt too.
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
API long __stdcall NtSetInformationFile(H, IOSB *, void *, D, D);
API int __stdcall SetEndOfFile(H);
API int __stdcall ReplaceFileW(const W *, const W *, const W *, D, void *, void *);
API int __stdcall MoveFileExW(const W *, const W *, D);
API int __stdcall CreateDirectoryW(const W *, void *);
API int __stdcall RemoveDirectoryW(const W *);
API int __stdcall ReadDirectoryChangesW(H, void *, D, int, D, D *, void *, void *);
API H __stdcall CreateFileMappingW(H, void *, D, D, D, const W *);
API D __stdcall WaitForSingleObject(H, D);
API H __stdcall CreateEventW(void *, int, int, const W *);
API int __stdcall GetOverlappedResult(H, void *, D *, int);
API int __stdcall DuplicateHandle(H, H, H, H *, D, int, D);
API H __stdcall GetCurrentProcess(void);
API int __stdcall CryptProtectData(void *, const W *, void *, void *, void *, D, void *);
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

// Opened with `access`, then: 13 delete it, 10 rename it to `to`, 4 set its time.
static int through(const W *p, D access, D class, const W *to) {
    union { unsigned char b[300]; Q q[8]; D d[8]; } u; IOSB io; D size, n = 0;
    H h = CreateFileW(p, access, 7, 0, 3, 0x02000000, 0);
    if (h == BAD) return -1;
    for (int i = 0; i < 300; i++) ((volatile unsigned char *)u.b)[i] = 0;
    if (class == 13) { u.b[0] = 1; size = 1; }
    else if (class == 4) { u.q[2] = 0x01C0000000000000ull; size = 40; }
    else { while (to[n]) { ((W *)(u.b + 20))[n] = to[n]; n++; } u.d[4] = n * 2; size = 20 + n * 2; }
    long s = NtSetInformationFile(h, &io, u.b, size, class);
    CloseHandle(h); return s >= 0;
}

static int through_reading(const W *p, D class, const W *to) { return through(p, 0x80000000, class, to); }

// Opened with `access`: may it be written, emptied, mapped to write, deleted?
static int changes(const W *p, D access) {
    int did = 0; D w; IOSB io; unsigned char one = 1; H d = 0;
    H h = CreateFileW(p, access, 7, 0, 3, 0, 0);
    if (h == BAD) return -1;
    if (WriteFile(h, "X", 1, &w, 0)) did |= 1;
    if (SetEndOfFile(h)) did |= 2;
    H m = CreateFileMappingW(h, 0, 4, 0, 0, 0); if (m) did |= 4, CloseHandle(m);
    if (DuplicateHandle(GetCurrentProcess(), h, GetCurrentProcess(), &d, 0x40000000, 0, 0)) did |= 8, CloseHandle(d);
    if (NtSetInformationFile(h, &io, &one, 1, 13) >= 0) did |= 16;
    CloseHandle(h); return did;
}
// CreateFile's `disposition` and `flags` succeed?
static int opens(const W *p, D access, D disposition, D flags) {
    H h = CreateFileW(p, access, 7, 0, disposition, flags, 0);
    if (h == BAD) return 0;
    CloseHandle(h); return 1;
}

// A watch of all of `dir`, for names and writes.
typedef struct { H dir; struct { Q a, b, c; H event; } o; D buf[1024]; } Watch;
static Watch etc, home;
static void again(Watch *w) { ReadDirectoryChangesW(w->dir, w->buf, sizeof w->buf, 1, 0x1B, 0, &w->o, 0); }
static void watch(Watch *w, const W *dir) {
    w->dir = CreateFileW(dir, 1, 7, 0, 3, 0x42000000, 0);
    w->o.event = CreateEventW(0, 1, 0, 0);
    again(w);
}
// What it has been told in the next `ms`: 1 of a name starting with `name`, 2 of others.
static int told(Watch *w, const W *name, D ms) {
    int all = 0; D n;
    while (WaitForSingleObject(w->o.event, ms) == 0) {
        ms = 1000;
        if (!GetOverlappedResult(w->dir, &w->o, &n, 0) || !n) return all;
        for (D *e = w->buf;; e = (D *)((char *)e + e[0])) {
            const W *at = (const W *)(e + 3); D i = 0;
            while (name[i] && i < e[2] / 2 && at[i] == name[i]) i++;
            all |= name[i] ? 2 : 1;
            if (!e[0]) break;
        }
        again(w);
    }
    return all;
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

    // Everyone may read \\pub, which is the system's.
    result(through_reading(L"C:\\pub\\keep1.txt", 13, 0) == 0, "a file I can only read isn't deleted through its handle");
    result(through_reading(L"C:\\pub\\keep2.txt", 10, L"\\??\\C:\\home\\rig\\taken.txt") == 0, "nor renamed away");
    result(through_reading(L"C:\\pub\\keep3.txt", 4, 0) == 0, "nor dated");
    result(through_reading(L"C:\\pub\\keep", 13, 0) == 0, "nor is an empty folder deleted");
    result(through_reading(L"C:\\pub\\keep", 10, L"\\??\\C:\\home\\rig\\taken") == 0, "nor renamed away");
    result(!DeleteFileW(L"C:\\pub\\keep1.txt"), "nor is the file deleted by its name");
    // Mine: with the access Windows asks a handle for, and not without.
    #define A L"C:\\home\\rig\\a.txt"
    #define B L"C:\\home\\rig\\b.txt"
    result(makes(A, "a") && through(A, 0x100, 4, 0) == 1, "my own file is dated");
    result(through(A, 0x10000, 10, L"\\??\\C:\\home\\rig\\b.txt") == 1 && first(B) == 'a', "and renamed");
    result(through_reading(B, 4, 0) == 0 && through_reading(B, 10, L"\\??\\C:\\home\\rig\\c.txt") == 0 && through_reading(B, 13, 0) == 0 && first(B) == 'a',
           "but not by a handle opened only to read");
    result(through(B, 0x10000, 13, 0) == 1 && !reads(B), "and deleted");

    // A handle can't do more than its user, however it was asked for.
    #define KEEP1 L"C:\\pub\\keep1.txt"
    result(changes(KEEP1, 0x02000000) == 0, "all I may have (MAXIMUM_ALLOWED) of a file I can only read is reading");
    result(changes(KEEP1, 0x80000000) == 0, "nor does reading it write, empty, map, duplicate or delete it");
    result(changes(KEEP1, 0x10000000) == -1 && changes(KEEP1, 0xC0000000) == -1, "GENERIC_ALL and writing are refused");
    result(changes(L"C:\\home\\alexandria\\secret.txt", 0x02000000) == -1, "MAXIMUM_ALLOWED doesn't open hers");
    #define MINE L"C:\\home\\rig\\mine1.txt"
    result(makes(MINE, "mine") && changes(MINE, 0x02000000) == 31 && !reads(MINE), "of my own file it is everything");
    result(!opens(KEEP1, 0x40000000, 2, 0) && !opens(KEEP1, 0x40000000, 5, 0) && !opens(KEEP1, 0x80000000, 2, 0), "not emptied by opening it");
    result(!opens(KEEP1, 0x80000000, 3, 0x04000000) && !opens(L"C:\\pub\\keep", 0x80000000, 3, 0x06000000), "nor deleted on closing, file or folder");
    #define HERS1 L"C:\\home\\alexandria\\gone8.txt"
    makes(MINE, "mine");
    result(!ReplaceFileW(KEEP1, MINE, 0, 0, 0, 0) && !ReplaceFileW(HERS1, MINE, 0, 0, 0, 0), "not replaced with mine");
    result(!ReplaceFileW(MINE, KEEP1, 0, 0, 0, 0) && !ReplaceFileW(MINE, HERS1, 0, 0, 0, 0), "nor taken to replace mine");
    makes(L"C:\\home\\rig\\mine2.txt", "2");
    result(!ReplaceFileW(MINE, L"C:\\home\\rig\\mine2.txt", HERS1, 0, 0, 0) && !ReplaceFileW(MINE, L"C:\\home\\rig\\mine2.txt", KEEP1, 0, 0, 0), "nor overwritten by a backup");
    result(!MoveFileExW(MINE, HERS1, 1) && !MoveFileExW(MINE, L"C:\\home\\alexandria\\new8.txt", 0), "nor by a rename");
    result(first(MINE) == 'm' && first(KEEP1) == 'k', "and all are as they were");
    result(ReplaceFileW(MINE, L"C:\\home\\rig\\mine2.txt", 0, 0, 0, 0) && first(MINE) == '2', "my own are replaced");

    // A folder to be deleted on closing, deleted before that: what has its
    // name by then stays.
    #define SPOT L"C:\\home\\rig\\spot"
    CreateDirectoryW(SPOT, 0);
    H spot = CreateFileW(SPOT, 0x80010000, 7, 0, 3, 0x06000000, 0);
    result(spot != BAD && RemoveDirectoryW(SPOT) && makes(SPOT, "s"), "a file is made where an open folder was");
    CloseHandle(spot);
    result(first(SPOT) == 's', "and isn't deleted in its place");

    // The exFAT disk: two folders there are hers, the third everyone's.
#define DISK L"C:\\mnt\\d1p0\\"
    result(!reads(DISK L"\u00C4rzte\\secret.txt"), "exFAT: not read as listed");
    result(!reads(DISK L"\u00E4RZTE\\secret.txt"), "exFAT: not read in another case");
    result(!reads(DISK L"\u0416\u0443\u043A\\secret.txt"), "exFAT: not read as listed (2)");
    result(!reads(DISK L"\u0436\u0443\u043A\\secret.txt"), "exFAT: not read in another case (2)");
    result(reads(DISK L"\u00D6ffen\\all.txt") && reads(DISK L"\u00F6FFEN\\ALL.TXT"), "exFAT: a shared folder is read in any case");

    // Watching a folder with all in it. Sealing something for this machine
    // makes its key, \\etc\\keys\\machine.key, in a folder only admins read.
    watch(&etc, L"C:\\etc"), watch(&home, L"C:\\home");
    result(etc.dir != BAD && home.dir != BAD, "\\etc and \\home open to be watched");
    makes(L"C:\\home\\rig\\watched.txt", "w");
    result(told(&home, L"rig\\", 5000) & 1, "I am told of my own files");
    struct { D len; void *at; } in = { 1, "k" }, out = { 0, 0 };
    result(CryptProtectData(&in, 0, 0, 0, 0, 5, &out), "the machine's key is made");
    result(!(told(&etc, L"keys\\", 3000) & 1), "and I'm not told of names in a folder I can't open");

    say(failed ? "path1: FAILED\r\n" : "path1: pass\r\n");
    CloseHandle(log_file);
    ExitProcess(failed);
}
