// disk1.exe: a disk's size and free space, asked every way programs ask, all
// agree, and follow a file being written. The figures are printed, and written
// to C:\disk1.txt, so tools/desktop_test/run.py can compare them with the
// volume itself.
typedef unsigned short W; typedef unsigned long D; typedef void *H; typedef unsigned long long Q;
#define API __declspec(dllimport)
API H __stdcall CreateFileW(const W *, D, D, void *, D, D, H);
API int __stdcall WriteFile(H, const void *, D, D *, void *);
API int __stdcall CloseHandle(H);
API int __stdcall DeleteFileW(const W *);
API D __stdcall GetLastError(void);
API H __stdcall GetStdHandle(D);
API void __stdcall ExitProcess(D);
API int __stdcall GetDiskFreeSpaceExW(const W *, Q *, Q *, Q *);
API int __stdcall GetDiskFreeSpaceExA(const char *, Q *, Q *, Q *);
API int __stdcall GetDiskFreeSpaceW(const W *, D *, D *, D *, D *);
typedef struct { Q status, info; } IOSB;
API long __stdcall NtQueryVolumeInformationFile(H, IOSB *, void *, D, D);
#define BAD ((H)-1)
#define MIB (1024 * 1024)

static H log_file; static int failed;
static void say(const char *s) {
    D n = 0, w; while (s[n]) n++;
    WriteFile(GetStdHandle((D)-11), s, n, &w, 0);
    if (log_file != BAD) WriteFile(log_file, s, n, &w, 0);
}
static void number(const char *what, Q v) {
    char b[24]; int i = 23; b[i] = 0;
    do { b[--i] = '0' + v % 10; v /= 10; } while (v);
    say(what); say(b + i); say("\n");
}
static void result(int ok, const char *what) {
    if (!ok) failed++;
    say(ok ? "ok      " : "FAILED  "); say(what); say("\n");
}
static char block[65536];

void start(void) {
    // Before anything is measured: the file itself takes space.
    log_file = CreateFileW(L"C:\\disk1.txt", 0x40000000, 1, 0, 2, 0, 0);
    say("disk1\n");
    Q mine = 0, all = 0, free = 0, a = 0, b = 0, c = 0;
    result(GetDiskFreeSpaceExW(L"C:\\", &mine, &all, &free), "GetDiskFreeSpaceExW(C:\\)");
    number("total ", all); number("free ", free);
    result(mine == free && free < all, "free is less than the disk, all of it mine");
    result(GetDiskFreeSpaceExW(0, &a, &b, &c) && a == mine && b == all, "the current disk, with no name given");
    result(GetDiskFreeSpaceExW(L"C:\\tests", &a, &b, &c) && a == mine && b == all, "a folder on it, without a backslash");
    result(GetDiskFreeSpaceExA("C:\\", &a, &b, 0) && a == mine && b == all, "GetDiskFreeSpaceExA, one answer not wanted");
    D spc = 0, bps = 0, fr = 0, tot = 0;
    result(GetDiskFreeSpaceW(L"C:\\", &spc, &bps, &fr, &tot) && (Q)fr * spc * bps == mine && (Q)tot * spc * bps == all,
        "GetDiskFreeSpaceW says the same");
    H dir = CreateFileW(L"C:\\", 0x80, 7, 0, 3, 0x02000000, 0);
    IOSB io; struct { Q total, free; D spu, bps; } size; struct { Q total, mine, free; D spu, bps; } full;
    result(!NtQueryVolumeInformationFile(dir, &io, &size, sizeof size, 3) && size.free * size.spu * size.bps == mine
        && size.total * size.spu * size.bps == all, "FileFsSizeInformation says the same");
    result(!NtQueryVolumeInformationFile(dir, &io, &full, sizeof full, 7) && full.mine * full.spu * full.bps == mine
        && full.total * full.spu * full.bps == all, "FileFsFullSizeInformation says the same");
    CloseHandle(dir);
    result(!GetDiskFreeSpaceExW(L"C:\\no such folder\\", &a, &b, &c) && GetLastError() == 3, "a folder that isn't there is refused");
    result(!GetDiskFreeSpaceExW(L"Q:\\", &a, &b, &c), "a disk that isn't there is refused");

    H f = CreateFileW(L"C:\\disk1.tmp", 0x40000000, 0, 0, 2, 0, 0);
    D n; int wrote = f != BAD;
    for (int i = 0; i < 8 * MIB / (int)sizeof block; i++) wrote = wrote && WriteFile(f, block, sizeof block, &n, 0);
    CloseHandle(f);
    result(wrote && GetDiskFreeSpaceExW(L"C:\\", &a, &b, &c) && a + 8 * MIB <= mine && a + 9 * MIB > mine && b == all,
        "8 MB written: 8 MB less free");
    DeleteFileW(L"C:\\disk1.tmp");
    result(GetDiskFreeSpaceExW(L"C:\\", &a, &b, &c) && a + MIB > mine, "deleted: free again");
    say(failed ? "disk1: FAILED\n" : "disk1: pass\n");
    CloseHandle(log_file);
    ExitProcess(failed);
}
