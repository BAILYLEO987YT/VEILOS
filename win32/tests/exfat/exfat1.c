/* exfat1: every change a program can make to an exFAT stick, through the
 * Windows file functions. It looks for volumes under C:\mnt with a folder
 * "exfat1" on them (tools/exfat_test/qemu.py makes them) and, on each:
 *
 *   read-only  tries each kind of change; every one must fail
 *   writable   does them all, checking what it reads back, and leaves files
 *              behind that qemu.py works out for itself and compares
 *
 * A volume with exfat1\fill.txt is instead filled until nothing more fits.
 * qemu.py knows the names and contents used here: change both together. */
typedef void *HANDLE;
typedef unsigned int DWORD;
typedef int BOOL;
typedef unsigned short WCHAR;
typedef unsigned char BYTE;
typedef long long LL;
typedef struct { DWORD lo, hi; } FILETIME;
typedef struct {
    DWORD attributes;
    FILETIME created, accessed, written;
    DWORD size_hi, size_lo, r0, r1;
    WCHAR name[260], short_name[14];
    DWORD pad[3];
} FIND_DATA;

#define API __declspec(dllimport)
API BOOL CloseHandle(HANDLE);
API BOOL CopyFileW(const WCHAR *, const WCHAR *, BOOL);
API BOOL CreateDirectoryW(const WCHAR *, void *);
API HANDLE CreateFileW(const WCHAR *, DWORD, DWORD, void *, DWORD, DWORD, HANDLE);
API BOOL DeleteFileW(const WCHAR *);
API void ExitProcess(DWORD);
API BOOL FindClose(HANDLE);
API HANDLE FindFirstFileW(const WCHAR *, FIND_DATA *);
API BOOL FindNextFileW(HANDLE, FIND_DATA *);
API BOOL FlushFileBuffers(HANDLE);
API BOOL GetFileSizeEx(HANDLE, LL *);
API BOOL GetFileTime(HANDLE, FILETIME *, FILETIME *, FILETIME *);
API DWORD GetLastError(void);
API HANDLE GetStdHandle(DWORD);
API BOOL MoveFileExW(const WCHAR *, const WCHAR *, DWORD);
API BOOL ReadFile(HANDLE, void *, DWORD, DWORD *, void *);
API BOOL RemoveDirectoryW(const WCHAR *);
API BOOL SetEndOfFile(HANDLE);
API BOOL SetFilePointerEx(HANDLE, LL, LL *, DWORD);
API BOOL SetFileTime(HANDLE, const FILETIME *, const FILETIME *, const FILETIME *);
API BOOL WriteFile(HANDLE, const void *, DWORD, DWORD *, void *);

#define RW 0xC0000000u
#define BAD ((HANDLE)(LL)-1)
enum { NEW = 1, ALWAYS = 2, EXISTING = 3, OPEN_ALWAYS = 4, TRUNCATE = 5 };

/* The compiler makes calls to these. */
void *memset(void *d, int c, unsigned long long n)
{
    for (volatile BYTE *p = d; n--;) *p++ = (BYTE)c;
    return d;
}
void *memcpy(void *d, const void *s, unsigned long long n)
{
    const BYTE *q = s;
    for (volatile BYTE *p = d; n--;) *p++ = *q++;
    return d;
}

static int failures;

static void say(const char *text)
{
    DWORD n = 0, got;
    while (text[n]) n++;
    WriteFile(GetStdHandle((DWORD)-11), text, n, &got, 0);
}

static void number(LL v)
{
    char b[24];
    int i = 23;
    b[i] = 0;
    do b[--i] = (char)('0' + v % 10); while (v /= 10);
    say(b + i);
}

static BOOL check(const char *what, BOOL ok)
{
    if (!ok) {
        failures++;
        say("exfat1: FAILED ");
        say(what);
        say(", error ");
        number(GetLastError());
        say("\r\n");
    }
    return ok;
}

/* Two paths at a time: `root` (the volume), a backslash and `rel`. */
static WCHAR root[64];
static WCHAR paths[2][700];
static const WCHAR *at(int slot, const WCHAR *rel)
{
    WCHAR *p = paths[slot];
    const WCHAR *r = root;
    while (*r) *p++ = *r++;
    *p++ = '\\';
    while ((*p++ = *rel++)) {}
    return paths[slot];
}
#define P(rel) at(0, rel)
#define Q(rel) at(1, rel)

/* Byte `i` of the contents called `seed`. */
static BYTE pattern(DWORD seed, LL i)
{
    return (BYTE)(i * 31 + seed + (i >> 8) * 7);
}

static BYTE buf[65536];

static BOOL put(HANDLE h, DWORD seed, LL off, DWORD len)
{
    DWORD got = 0;
    for (DWORD i = 0; i < len; i++) buf[i] = pattern(seed, off + i);
    return SetFilePointerEx(h, off, 0, 0) && WriteFile(h, buf, len, &got, 0) && got == len;
}

/* `len` bytes at `off` are the pattern (or zeros, for seed 0). */
static BOOL is(HANDLE h, DWORD seed, LL off, LL len)
{
    DWORD got;
    if (!SetFilePointerEx(h, off, 0, 0)) return 0;
    while (len > 0) {
        DWORD n = len > (LL)sizeof buf ? sizeof buf : (DWORD)len;
        if (!ReadFile(h, buf, n, &got, 0) || got != n) return 0;
        for (DWORD i = 0; i < n; i++)
            if (buf[i] != (seed ? pattern(seed, off + i) : 0)) return 0;
        off += n;
        len -= n;
    }
    return 1;
}

static HANDLE open(const WCHAR *path, DWORD how)
{
    return CreateFileW(path, RW, 7, 0, how, 0x80, 0);
}

static LL size_of(HANDLE h)
{
    LL s = -1;
    GetFileSizeEx(h, &s);
    return s;
}

static BOOL resize(HANDLE h, LL len)
{
    return SetFilePointerEx(h, len, 0, 0) && SetEndOfFile(h) && size_of(h) == len;
}

/* A file of `len` bytes of the pattern, written `step` at a time. */
static BOOL make(const WCHAR *path, DWORD seed, LL len, DWORD step)
{
    HANDLE h = open(path, ALWAYS);
    BOOL ok = h != BAD;
    for (LL off = 0; ok && off < len; off += step)
        ok = put(h, seed, off, len - off < step ? (DWORD)(len - off) : step);
    return CloseHandle(h) && ok;
}

static BOOL exists(const WCHAR *path)
{
    FIND_DATA d;
    HANDLE h = FindFirstFileW(path, &d);
    if (h == BAD) return 0;
    FindClose(h);
    return 1;
}

/* A name: `stem` and a number of three digits. */
static WCHAR numbered[320];
static const WCHAR *with_number(const WCHAR *stem, int n)
{
    WCHAR *p = numbered;
    while (*stem) *p++ = *stem++;
    *p++ = (WCHAR)('0' + n / 100);
    *p++ = (WCHAR)('0' + n / 10 % 10);
    *p++ = (WCHAR)('0' + n % 10);
    *p = 0;
    return numbered;
}

/* 255 characters: "exfat1\", then one pattern over and over. */
static WCHAR long_name[300];
static const WCHAR *longest(WCHAR first)
{
    static const WCHAR part[] = L"Длинное имя 長い名前 é";
    int n = 0;
    for (const WCHAR *s = L"exfat1\\"; *s; s++) long_name[n++] = *s;
    long_name[n++] = first;
    for (int i = 0; i < 254; i++) long_name[n++] = part[i % (sizeof part / 2 - 1)];
    long_name[n - 1] = 'z'; /* not a space */
    long_name[n] = 0;
    return long_name;
}

#define FOLDER L"exfat1\\Новая папка 文件夹 😀"

static void refused(void)
{
    /* The host made exfat1\old1.bin. */
    int before = failures;
    HANDLE h = open(P(L"exfat1\\no.txt"), NEW);
    check("creating a file is refused", h == BAD);
    check("making a folder is refused", !CreateDirectoryW(P(L"exfat1\\no"), 0));
    check("deleting is refused", !DeleteFileW(P(L"exfat1\\old1.bin")));
    check("renaming is refused", !MoveFileExW(P(L"exfat1\\old1.bin"), Q(L"exfat1\\no.bin"), 0));
    check("emptying is refused", open(P(L"exfat1\\old1.bin"), TRUNCATE) == BAD);
    h = open(P(L"exfat1\\old1.bin"), EXISTING);
    if (h != BAD) {
        check("writing is refused", !put(h, 1, 0, 100));
        check("truncating is refused", !resize(h, 10));
        CloseHandle(h);
    }
    h = CreateFileW(P(L"exfat1\\old1.bin"), 0x80000000u, 7, 0, EXISTING, 0, 0);
    check("reading works", h != BAD && is(h, 1, 0, size_of(h)) && size_of(h) == 300000);
    CloseHandle(h);
    say(before == failures ? "exfat1: read-only, all refused\r\n" : "exfat1: read-only, but NOT all refused\r\n");
}

static void fill(void)
{
    HANDLE h = open(P(L"exfat1\\full.bin"), NEW);
    LL len = 0;
    DWORD step = sizeof buf;
    check("creating full.bin", h != BAD);
    /* Down to single bytes, so that nothing is left. */
    while (step) {
        if (put(h, 9, len, step)) len += step;
        else step /= 2;
    }
    check("full.bin has what was written", size_of(h) == len && is(h, 9, 0, len));
    check("no room for a file", !make(P(L"exfat1\\more.bin"), 3, 100, 100));
    DeleteFileW(P(L"exfat1\\more.bin")); /* it may be there, empty */
    check("no room for a folder", !CreateDirectoryW(P(L"exfat1\\more"), 0));
    /* Room again: what goes in must not disturb full.bin. */
    check("deleting old2.bin", DeleteFileW(P(L"exfat1\\old2.bin")));
    check("room again", make(P(L"exfat1\\after.bin"), 4, 100000, 7777));
    check("full.bin is as it was", is(h, 9, 0, len));
    CloseHandle(h);
    say("exfat1: full at ");
    number(len);
    say("\r\n");
}

static void work(void)
{
    HANDLE h, g;
    DWORD n;

    /* Folders, and contiguous and empty files. */
    check("making a folder", CreateDirectoryW(P(FOLDER), 0));
    check("a folder in it", CreateDirectoryW(P(FOLDER L"\\inner"), 0));
    check("a big file", make(P(FOLDER L"\\big.bin"), 2, 1300001, 50001));
    check("an empty file", make(P(FOLDER L"\\empty"), 3, 0, 1));
    check("found by another case", exists(P(L"EXFAT1\\новая ПАПКА 文件夹 😀\\BIG.bin")));

    /* Two files growing in turn: both end up in pieces. */
    h = open(P(L"exfat1\\turn1.bin"), NEW);
    g = open(P(L"exfat1\\turn2.bin"), NEW);
    for (int i = 0; i < 48; i++)
        if (!check("growing in turn", put(h, 4, i * 5000, 5000) && put(g, 5, i * 5000, 5000))) break;
    check("turn1 reads back", is(h, 4, 0, 240000));
    check("turn2 reads back", is(g, 5, 0, 240000));
    /* In the middle, shorter, then longer: the new part is zeros. */
    check("over the middle", put(h, 6, 100000, 30000) && is(h, 4, 0, 100000) && is(h, 6, 100000, 30000) && is(h, 4, 130000, 110000));
    check("shorter", resize(g, 70001));
    check("longer", resize(g, 150000) && is(g, 5, 0, 70001) && is(g, 0, 70001, 79999));
    check("past the end", put(g, 7, 200000, 1000) && size_of(g) == 201000 && is(g, 0, 70001, 129999) && is(g, 7, 200000, 1000));
    FILETIME when = { 0x4E9D4000, 0x01DC0000 }, got = { 0, 0 };
    check("setting the time", SetFileTime(h, 0, 0, &when) && GetFileTime(h, 0, 0, &got));
    check("the time reads back", got.hi == when.hi && got.lo / 100000 == when.lo / 100000);
    check("flushing", FlushFileBuffers(g));
    CloseHandle(h);
    CloseHandle(g);

    /* Files another system wrote, in pieces: longer, shorter, gone. */
    h = open(P(L"exfat1\\old1.bin"), EXISTING);
    check("old1 longer", h != BAD && size_of(h) == 300000 && put(h, 1, 300000, 60000) && is(h, 1, 0, 360000));
    CloseHandle(h);
    h = open(P(L"exfat1\\old2.bin"), EXISTING);
    check("old2 shorter", h != BAD && is(h, 2, 0, 300000) && resize(h, 12345));
    CloseHandle(h);
    check("old3 gone", DeleteFileW(P(L"exfat1\\old3.bin")) && !exists(P(L"exfat1\\old3.bin")));

    /* Names. */
    check("a 255-character name", make(P(longest('a')), 8, 5000, 5000));
    check("renaming it", MoveFileExW(P(longest('a')), Q(longest('b')), 0));
    check("a rename in place", make(P(L"exfat1\\before.txt"), 10, 700, 700) && MoveFileExW(P(L"exfat1\\before.txt"), Q(L"exfat1\\after 😀.txt"), 0));
    check("a change of case", make(P(L"exfat1\\ÉCOLE.txt"), 11, 800, 800) && MoveFileExW(P(L"exfat1\\ÉCOLE.txt"), Q(L"exfat1\\École.txt"), 0));
    check("a move into a folder", make(P(L"exfat1\\moving.bin"), 12, 90000, 9000) && MoveFileExW(P(L"exfat1\\moving.bin"), Q(FOLDER L"\\inner\\moved.bin"), 0));
    check("a rename onto a file", make(P(L"exfat1\\new.txt"), 13, 900, 900) && make(P(L"exfat1\\taken.txt"), 14, 50000, 50000)
        && !MoveFileExW(P(L"exfat1\\new.txt"), Q(L"exfat1\\taken.txt"), 0) && MoveFileExW(P(L"exfat1\\new.txt"), Q(L"exfat1\\taken.txt"), 1));
    check("a folder moved with its files", CreateDirectoryW(P(L"exfat1\\from"), 0) && make(P(L"exfat1\\from\\in it.bin"), 15, 40000, 3333)
        && MoveFileExW(P(L"exfat1\\from"), Q(FOLDER L"\\to"), 0));
    check("a folder can't go into itself", !MoveFileExW(P(FOLDER), Q(FOLDER L"\\inner\\itself"), 0));
    check("written over whole", make(P(L"exfat1\\taken.txt"), 16, 200, 200));

    /* A folder growing past a cluster, and holes in it filled again. */
    check("a folder for many", CreateDirectoryW(P(L"exfat1\\many"), 0));
    for (int i = 0; i < 150; i++)
        if (!check("many files", make(P(with_number(L"exfat1\\many\\файл с длинным именем номер ", i)), 20 + i, i * 37, 5000))) break;
    for (int i = 0; i < 150; i += 3)
        if (!check("deleting some", DeleteFileW(P(with_number(L"exfat1\\many\\файл с длинным именем номер ", i))))) break;
    for (int i = 0; i < 30; i++)
        if (!check("and more", make(P(with_number(L"exfat1\\many\\m", i)), 200 + i, 100, 100))) break;
    FIND_DATA d;
    n = 0;
    h = FindFirstFileW(P(L"exfat1\\many\\*"), &d);
    if (h != BAD) {
        do n += !(d.attributes & 0x10); while (FindNextFileW(h, &d));
        FindClose(h);
    }
    check("listing them", n == 130);

    /* Deleting folders. */
    check("a folder with files stays", !RemoveDirectoryW(P(L"exfat1\\many")));
    check("an empty one goes", CreateDirectoryW(P(L"exfat1\\gone"), 0) && RemoveDirectoryW(P(L"exfat1\\gone")) && !exists(P(L"exfat1\\gone")));

    /* From VEILOS's own disk. */
    check("copying onto it", CopyFileW(L"C:\\WALLPAPR.JPG", P(L"exfat1\\copied.jpg"), 0));
    say("exfat1: written\r\n");
}

void start(void)
{
    static WCHAR found[8][64];
    FIND_DATA d;
    int volumes = 0;
    HANDLE f = FindFirstFileW(L"C:\\mnt\\*", &d);
    if (f != BAD) {
        do {
            if (d.name[0] == '.' || volumes == 8) continue;
            WCHAR *p = found[volumes];
            for (const WCHAR *s = L"C:\\mnt\\"; *s;) *p++ = *s++;
            for (const WCHAR *s = d.name; *s && p < found[volumes] + 60;) *p++ = *s++;
            *p = 0;
            volumes++;
        } while (FindNextFileW(f, &d));
        FindClose(f);
    }
    for (int i = 0; i < volumes; i++) {
        memcpy(root, found[i], sizeof root);
        if (!exists(P(L"exfat1"))) continue;
        char name[64];
        int k = 0;
        for (; root[k]; k++) name[k] = (char)root[k];
        name[k] = 0;
        say("exfat1: on ");
        say(name);
        say("\r\n");
        HANDLE h = open(P(L"exfat1\\probe"), NEW);
        if (h == BAD) {
            refused();
            continue;
        }
        CloseHandle(h);
        check("deleting the probe", DeleteFileW(P(L"exfat1\\probe")));
        if (exists(P(L"exfat1\\fill.txt"))) fill();
        else work();
    }
    say("exfat1: done, ");
    number(failures);
    say(" failures\r\n");
    ExitProcess(failures != 0);
}
