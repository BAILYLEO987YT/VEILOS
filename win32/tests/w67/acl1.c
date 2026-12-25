// Access lists on files and folders (BROWSER_DESIGN.md, B6): one that's set
// holds, for the program that set it too, for what's inside a folder, and as
// files are renamed and deleted. A program in an AppContainer gets what a list
// gives it and nothing beside. No C runtime and no SDK (build.sh).
typedef unsigned long long U64;
typedef unsigned int U32;
typedef unsigned short W;
typedef unsigned char U8;
typedef void *H;
#define IMP __declspec(dllimport)
#define ME ((H)-1)

IMP H GetStdHandle(U32);
IMP int WriteFile(H, const void *, U32, U32 *, void *);
IMP int ReadFile(H, void *, U32, U32 *, void *);
IMP void ExitProcess(U32);
IMP U32 GetLastError(void);
IMP W *GetCommandLineW(void);
IMP U32 GetModuleFileNameW(H, W *, U32);
IMP H CreateFileW(const W *, U32, U32, void *, U32, U32, H);
IMP int DeleteFileW(const W *);
IMP int RemoveDirectoryW(const W *);
IMP int MoveFileW(const W *, const W *);
IMP int CreateDirectoryW(const W *, void *);
IMP int CloseHandle(H);
IMP void *LocalFree(void *);
IMP U32 WaitForSingleObject(H, U32);
IMP int GetExitCodeProcess(H, U32 *);
IMP int TerminateProcess(H, U32);
IMP int CreateProcessW(const W *, W *, void *, void *, int, U32, void *, const W *, void *, void *);
IMP int InitializeProcThreadAttributeList(void *, U32, U32, U64 *);
IMP int UpdateProcThreadAttribute(void *, U32, U64, const void *, U64, void *, U64 *);
IMP int DeriveAppContainerSidFromAppContainerName(const W *, U8 **);
IMP int ConvertStringSidToSidW(const W *, U8 **);
IMP int EqualSid(const void *, const void *);
IMP U32 GetNamedSecurityInfoW(const W *, U32, U32, U8 **, U8 **, U8 **, U8 **, void **);
IMP U32 SetNamedSecurityInfoW(const W *, U32, U32, void *, void *, void *, void *);
IMP U32 SetSecurityInfo(H, U32, U32, void *, void *, void *, void *);
IMP int OpenProcessToken(H, U32, H *);
IMP int DuplicateTokenEx(H, U32, void *, U32, U32, H *);
IMP int SetTokenInformation(H, U32, const void *, U32);
IMP int ImpersonateLoggedOnUser(H);
IMP int RevertToSelf(void);
IMP int GetFileSecurityW(const W *, U32, void *, U32, U32 *);
IMP U32 SetEntriesInAclW(U32, void *, void *, U8 **);

static int failed;
static const char *who = "the user's";
void *memset(void *d, int c, U64 n) { U8 *p = d; while (n--) *p++ = c; return d; }
static void out(const char *s) {
    U32 n = 0, w;
    while (s[n]) n++;
    WriteFile(GetStdHandle((U32)-11), s, n, &w, 0);
}
static void hex(U64 v) {
    char b[17]; int i = 16; b[16] = 0;
    do { b[--i] = "0123456789abcdef"[v & 15]; v >>= 4; } while (v);
    out(b + i);
}
static void check_(const char *what, int ok, U64 got) {
    if (ok) return;
    failed++;
    out("FAIL "); out(who); out(": "); out(what); out(" (got 0x"); hex(got); out(")\n");
}
#define check(what, ok, got) do { int ok_ = !!(ok); check_(what, ok_, (U64)(got)); } while (0)

#define ROOT L"C:\\home\\rig\\acl1"
#define GIVEN ROOT L"\\given"
#define READ_ 0x80000000u
#define WRITE_ 0x40000000u
#define ALL_ 0x10000000u

static U32 opens(const W *path, U32 access) {
    H h = CreateFileW(path, access, 7, 0, access & WRITE_ ? 4 : 3, 0x02000000, 0);
    if (h == (H)-1) return GetLastError();
    CloseHandle(h);
    return 0;
}
static U32 gone(const W *path) { return DeleteFileW(path) ? 0 : GetLastError(); }

// EXPLICIT_ACCESS: rights, mode (1 grant, 3 deny), what inherits, a trustee.
typedef struct { U32 rights, mode, inherits, pad; U64 multiple; U32 multiple_op, form, type, pad2; void *sid; } Explicit;
#define INSIDE 3 // files and folders in it
static U32 add(const W *path, void *sid, U32 rights, U32 mode, U32 inherits, U32 more) {
    U8 *had, *made; void *sd;
    Explicit e = {rights, mode, inherits, 0, 0, 0, 0, 0, 0, sid};
    U32 r = GetNamedSecurityInfoW(path, 1, 4, 0, 0, &had, 0, &sd);
    if (r) return r;
    if ((r = SetEntriesInAclW(1, &e, had, &made))) return r;
    r = SetNamedSecurityInfoW(path, 1, 4 | more, 0, 0, made, 0);
    LocalFree(sd); LocalFree(made);
    return r;
}
// How many entries it has, and how many of them its own.
static U32 entries(const W *path, U32 *own, U8 **owner, U32 *control) {
    U8 *acl; static void *sd; U32 n, r = GetNamedSecurityInfoW(path, 1, 5, owner, 0, &acl, 0, &sd);
    *own = 0;
    if (r || !acl) return r ? ~r : 0;
    if (control) *control = *(W *)((U8 *)sd + 2);
    n = *(W *)(acl + 4);
    U8 *a = acl + 8;
    for (U32 i = 0; i < n; i++, a += *(W *)(a + 2)) *own += !(a[1] & 0x10);
    return n;
}

static void child(void) {
    U32 e;
    who = "the container's";
    check("a file it's given", !(e = opens(GIVEN L"\\one.txt", READ_)), e);
    check("to write", !(e = opens(GIVEN L"\\one.txt", WRITE_)), e);
    check("make one", !(e = opens(GIVEN L"\\made.txt", WRITE_)), e);
    check("delete it", !(e = gone(GIVEN L"\\made.txt")), e);
    check("deeper", !(e = opens(GIVEN L"\\in\\two.txt", READ_ | WRITE_)), e);
    check("make a folder", CreateDirectoryW(GIVEN L"\\own", 0), GetLastError());
    check("and a file in it", !(e = opens(GIVEN L"\\own\\x.txt", WRITE_)) && !gone(GIVEN L"\\own\\x.txt"), e);
    check("delete that", RemoveDirectoryW(GIVEN L"\\own"), GetLastError());
    check("cut off from above", (e = opens(GIVEN L"\\cut\\three.txt", READ_)) == 5, e);
    check("to read only", !(e = opens(ROOT L"\\read.txt", READ_)), e);
    check("not to write", (e = opens(ROOT L"\\read.txt", WRITE_)) == 5, e);
    check("nor delete", (e = gone(ROOT L"\\read.txt")) == 5, e);
    check("what's beside", (e = opens(ROOT L"\\not.txt", READ_)) == 5, e);
    check("the folder it's in", (e = opens(ROOT, READ_)) == 5, e);
    check("by another name", (e = opens(GIVEN L"\\..\\not.txt", READ_)) == 5, e);
    U8 *own; DeriveAppContainerSidFromAppContainerName(L"veilos.acl1", &own);
    check("give itself more", add(ROOT L"\\not.txt", own, ALL_, 1, 0, 0) != 0, 0);
    check("of what it has", (e = add(GIVEN, own, ALL_, 1, INSIDE, 0)) == 5, e);
    H h = CreateFileW(GIVEN L"\\one.txt", READ_, 7, 0, 3, 0, 0);
    check("by a handle", (e = SetSecurityInfo(h, 1, 4, 0, 0, 0, 0)) == 5, e);
    ExitProcess(failed ? 1 : 0x42);
}

static void make(const W *path) {
    H h = CreateFileW(path, WRITE_, 0, 0, 2, 0, 0); U32 n;
    check("make a file", h != (H)-1 && WriteFile(h, "acl", 3, &n, 0), GetLastError());
    CloseHandle(h);
}

void start(void) {
    const W *c = GetCommandLineW();
    while (*c && *c != ' ') c++;
    while (*c == ' ') c++;
    if (*c) child();
    U8 *box, *user, *everyone, *owner; U32 e, n, own, control;
    DeriveAppContainerSidFromAppContainerName(L"veilos.acl1", &box);
    ConvertStringSidToSidW(L"S-1-5-32-545", &user); // Users
    ConvertStringSidToSidW(L"S-1-1-0", &everyone);
    CreateDirectoryW(ROOT, 0); CreateDirectoryW(GIVEN, 0); CreateDirectoryW(GIVEN L"\\in", 0); CreateDirectoryW(GIVEN L"\\cut", 0);
    make(GIVEN L"\\one.txt"); make(GIVEN L"\\in\\two.txt"); make(GIVEN L"\\cut\\three.txt"); make(ROOT L"\\read.txt"); make(ROOT L"\\not.txt");

    n = entries(ROOT L"\\not.txt", &own, &owner, 0);
    check("a list to begin with, none of it its own", n >= 2 && n < 100 && !own, n);
    U8 *it; U32 us = 0;
    GetNamedSecurityInfoW(GetCommandLineW(), 1, 1, 0, 0, 0, 0, 0);
    check("a system file's owner is another", entries(L"C:\\system\\ntdll.dll", &own, &it, 0) > 2 && !EqualSid(it, owner), us);
    check("no such file", GetNamedSecurityInfoW(ROOT L"\\none", 1, 4, 0, 0, &it, 0, (void **)&it) == 2, 0);
    check("a system file's isn't the user's to change", (e = add(L"C:\\system\\ntdll.dll", everyone, ALL_, 1, 0, 0)) == 5, e);
    U8 small[8]; U32 need = 0;
    check("room for it", !GetFileSecurityW(ROOT, 4, small, 8, &need) && GetLastError() == 122 && need > 40, need);

    check("give a folder", !(e = add(GIVEN, box, 0xE0010000, 1, INSIDE, 0)), e);
    n = entries(GIVEN, &own, &owner, 0);
    check("... has it", own == 1 && n >= 3, (U64)n << 32 | own);
    n = entries(GIVEN L"\\in\\two.txt", &own, &owner, 0);
    check("... and what's inside, from above", own == 0 && n >= 3, (U64)n << 32 | own);
    check("a file to read", !(e = add(ROOT L"\\read.txt", box, 0xA0000000, 1, 0, 0)), e);
    // Cut off, and only for its own user.
    check("cut one off", !(e = add(GIVEN L"\\cut", everyone, ALL_, 1, INSIDE, 0x80000000)), e);
    n = entries(GIVEN L"\\cut", &own, &owner, &control);
    check("... it says so", n == own && own == 1 && control & 0x1000, (U64)control << 32 | n);
    check("the user's still in", !(e = opens(GIVEN L"\\cut\\three.txt", READ_)), e);

    static W self[300], line[] = L"acl1 x";
    U64 what[3] = {(U64)box, 0, 0}, attributes[32], size = sizeof attributes, startup[14], s[3]; U32 code = 0;
    GetModuleFileNameW(0, self, 300);
    InitializeProcThreadAttributeList(attributes, 1, 0, &size);
    UpdateProcThreadAttribute(attributes, 0, 0x20009, what, 24, 0, 0);
    memset(startup, 0, sizeof startup);
    *(U32 *)startup = 112; startup[13] = (U64)attributes;
    check("start one in a container", CreateProcessW(self, line, 0, 0, 0, 0x80000, 0, 0, startup, s), GetLastError());
    if (WaitForSingleObject((H)s[0], 30000)) TerminateProcess((H)s[0], 99);
    GetExitCodeProcess((H)s[0], &code);
    check("the container's", code == 0x42, code);

    // Kept from everybody holds for the program that did it, and it can undo it.
    #define KEPT ROOT L"\\not.txt"
    #define MOVED ROOT L"\\moved.txt"
    check("keep one from everybody", !(e = add(KEPT, everyone, WRITE_, 3, 0, 0)), e);
    check("it isn't written", (e = opens(KEPT, WRITE_)) == 5, e);
    check("deny reading too", !(e = add(KEPT, everyone, ALL_, 3, 0, 0)), e);
    check("nor read", (e = opens(KEPT, READ_)) == 5, e);
    check("undo it", !(e = SetNamedSecurityInfoW(KEPT, 1, 4, 0, 0, 0, 0)), e);
    check("and it's anybody's", !(e = opens(KEPT, READ_ | WRITE_)), e);
    check("keep it from writing again", !(e = add(KEPT, everyone, 0x2, 3, 0, 0)), e);
    check("rename it", MoveFileW(KEPT, MOVED), GetLastError());
    check("it's kept still", (e = opens(MOVED, WRITE_)) == 5, e);
    make(KEPT);
    check("another there isn't", !(e = opens(KEPT, WRITE_)), e);
    check("delete it", !(e = gone(MOVED)), e);
    make(MOVED);
    check("nor one made after it", !(e = opens(MOVED, WRITE_)), e);

    // Labels: a low one lets a low program write; none above one's own.
    static const U32 LOW[] = {0x001C0002, 1, 0x00140311, 1, 0x101, 0x10000000, 0x1000}, HIGH[] = {0x001C0002, 1, 0x00140311, 1, 0x101, 0x10000000, 0x3000};
    check("a low label", !(e = SetNamedSecurityInfoW(ROOT, 1, 0x10, 0, 0, 0, (void *)LOW)), e);
    U8 *label = 0; void *sd;
    check("... is there", !(e = GetNamedSecurityInfoW(ROOT, 1, 0x10, 0, 0, 0, &label, &sd)) && label && *(U32 *)(label + 24) == 0x1000, e);
    label = 0;
    check("... and inside", !(e = GetNamedSecurityInfoW(MOVED, 1, 0x10, 0, 0, 0, &label, &sd)) && label && label[9] & 0x10, e);
    check("no higher than this program", SetNamedSecurityInfoW(ROOT, 1, 0x10, 0, 0, 0, (void *)HIGH) != 0, 0);
    H own_, low, was; struct { U64 sid; U32 how, pad; } level = {(U64)&LOW[4], 0x20};
    OpenProcessToken(ME, 0xF01FF, &own_);
    DuplicateTokenEx(own_, 0xF01FF, 0, 2, 2, &low);
    check("a low token", SetTokenInformation(low, 25, &level, 28) && ImpersonateLoggedOnUser(low), GetLastError()); (void)was;
    U32 in = opens(MOVED, WRITE_), beside = opens(L"C:\\home\\rig\\acl1-beside.txt", WRITE_);
    RevertToSelf();
    check("it writes there", !in, in);
    check("and not beside", beside == 5, beside);
    check("take it off", !(e = SetNamedSecurityInfoW(ROOT, 1, 0x10, 0, 0, 0, 0)), e);

    // Kept on the disk.
    static char text[8192]; H h = CreateFileW(L"C:\\etc\\access.vdb", READ_, 7, 0, 3, 0, 0); int there = 0;
    ReadFile(h, text, sizeof text - 1, &n, 0); CloseHandle(h);
    for (U32 i = 0; i + 21 < n; i++) { const char *w = "/home/rig/acl1/given\t"; int k = 0; while (w[k] && text[i + k] == w[k]) k++; there |= !w[k]; }
    check("written down", there, n);

    DeleteFileW(MOVED); DeleteFileW(KEPT); DeleteFileW(ROOT L"\\read.txt"); DeleteFileW(GIVEN L"\\cut\\three.txt"); DeleteFileW(GIVEN L"\\in\\two.txt"); DeleteFileW(GIVEN L"\\one.txt");
    RemoveDirectoryW(GIVEN L"\\cut"); RemoveDirectoryW(GIVEN L"\\in"); RemoveDirectoryW(GIVEN);
    check("all gone", RemoveDirectoryW(ROOT), GetLastError());
    out(failed ? "acl1: FAILED\n" : "acl1: all passed\n");
    ExitProcess(failed != 0);
}
