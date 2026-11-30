// A7: a sample sign-in method driver for VEILOS (ACCOUNTS_DESIGN.md,
// section 3; the interface is described in src/security/signin.rs).
//
// FOR TESTING ONLY. Its "checks" are a toy mixing function, not
// cryptography, and its "security key" is always present while the driver
// is loaded. It shows the interface working end to end:
//
//   testcode  typed   a code chosen at SIGNIN ADD (4+ characters); gives a
//                     stable secret, so it opens the saved keys too.
//   testkey   device  nothing typed (Sign in with the field empty): a
//                     simulated security key; gives no secret, so after
//                     signing in with it the keys wait for KEYS OPEN.
//
// Plain C with no WDK headers: built with clang and lld-link (build.sh).

typedef unsigned char UCHAR;
typedef unsigned short USHORT, WCHAR;
typedef unsigned int ULONG;
typedef unsigned long long ULONG64;
typedef long NTSTATUS;
typedef void *PVOID;
typedef const WCHAR *PCWSTR;

#define STATUS_SUCCESS          ((NTSTATUS)0x00000000L)
#define STATUS_UNSUCCESSFUL     ((NTSTATUS)0xC0000001L)
#define STATUS_INVALID_PARAMETER ((NTSTATUS)0xC000000DL)
#define STATUS_BUFFER_TOO_SMALL ((NTSTATUS)0xC0000023L)
#define STATUS_LOGON_FAILURE    ((NTSTATUS)0xC000006DL)
#define STATUS_NOT_SUPPORTED    ((NTSTATUS)0xC00000BBL)

typedef struct UNICODE_STRING { USHORT Length, MaximumLength; WCHAR *Buffer; } UNICODE_STRING;

__declspec(dllimport) PVOID MmGetSystemRoutineAddress(UNICODE_STRING *Name);
__declspec(dllimport) ULONG DbgPrint(const char *Format, ...);

// The interface (src/security/signin.rs).
typedef NTSTATUS (*ENROLL_FN)(PVOID Context, PCWSTR User, PCWSTR Input,
                              UCHAR *Data, ULONG DataMax, ULONG *DataLength);
typedef NTSTATUS (*VERIFY_FN)(PVOID Context, PCWSTR User, const UCHAR *Data,
                              ULONG DataLength, PCWSTR Input, UCHAR *Secret,
                              ULONG SecretMax, ULONG *SecretLength);
typedef struct VEIL_SIGNIN_METHOD {
    ULONG Size;
    ULONG Version;
    PCWSTR Name;
    PCWSTR Label;
    ULONG Prompt;   // 0 typed, 1 device
    ULONG Flags;    // 1: Verify gives a stable secret
    ENROLL_FN Enroll;
    VERIFY_FN Verify;
    PVOID Context;
} VEIL_SIGNIN_METHOD;
typedef NTSTATUS (*REGISTER_FN)(const VEIL_SIGNIN_METHOD *Method);

#define TAG_LEN 32

// -----| a toy mix (NOT cryptography) |-----

static ULONG64 mix64(ULONG64 h, ULONG64 v) {
    h ^= v + 0x9E3779B97F4A7C15ull + (h << 6) + (h >> 2);
    h *= 0xBF58476D1CE4E5B9ull;
    h ^= h >> 31;
    return h;
}

// TAG_LEN bytes from a domain, the user's name and an input.
static void toy_tag(ULONG64 domain, PCWSTR user, PCWSTR input, UCHAR *out) {
    ULONG64 h = domain;
    for (PCWSTR p = user; *p; p++) h = mix64(h, *p);
    h = mix64(h, 0xFFFF);
    for (PCWSTR p = input; *p; p++) h = mix64(h, *p);
    for (int i = 0; i < TAG_LEN; i += 8) {
        h = mix64(h, (ULONG64)i);
        for (int j = 0; j < 8; j++) out[i + j] = (UCHAR)(h >> (8 * j));
    }
}

static int wlen(PCWSTR s) { int n = 0; while (s[n]) n++; return n; }

static int same(const UCHAR *a, const UCHAR *b, ULONG n) {
    UCHAR d = 0;
    for (ULONG i = 0; i < n; i++) d |= a[i] ^ b[i];
    return d == 0;
}

// -----| testcode: typed |-----

#define CODE_CHECK  0x7465737463306465ull
#define CODE_SECRET 0x5345435245543031ull

static NTSTATUS CodeEnroll(PVOID ctx, PCWSTR user, PCWSTR input, UCHAR *data, ULONG max, ULONG *len) {
    (void)ctx;
    if (wlen(input) < 4) {
        DbgPrint("veilauth: testcode needs 4 or more characters\n");
        return STATUS_INVALID_PARAMETER;
    }
    if (max < TAG_LEN) return STATUS_BUFFER_TOO_SMALL;
    toy_tag(CODE_CHECK, user, input, data);
    *len = TAG_LEN;
    return STATUS_SUCCESS;
}

static NTSTATUS CodeVerify(PVOID ctx, PCWSTR user, const UCHAR *data, ULONG len, PCWSTR input,
                           UCHAR *secret, ULONG max, ULONG *slen) {
    UCHAR tag[TAG_LEN];
    (void)ctx;
    if (len != TAG_LEN) return STATUS_LOGON_FAILURE;
    toy_tag(CODE_CHECK, user, input, tag);
    if (!same(tag, data, TAG_LEN)) return STATUS_LOGON_FAILURE;
    if (max < TAG_LEN) return STATUS_BUFFER_TOO_SMALL;
    toy_tag(CODE_SECRET, user, input, secret);
    *slen = TAG_LEN;
    return STATUS_SUCCESS;
}

// -----| testkey: a simulated device |-----

#define KEY_ID 0x4B45595F49445F31ull
static const WCHAR NOTHING[] = { 0 };

static NTSTATUS KeyEnroll(PVOID ctx, PCWSTR user, PCWSTR input, UCHAR *data, ULONG max, ULONG *len) {
    (void)ctx; (void)input;
    if (max < TAG_LEN) return STATUS_BUFFER_TOO_SMALL;
    // "Touching the key": it is always there in this sample.
    toy_tag(KEY_ID, user, NOTHING, data);
    *len = TAG_LEN;
    DbgPrint("veilauth: testkey enrolled\n");
    return STATUS_SUCCESS;
}

static NTSTATUS KeyVerify(PVOID ctx, PCWSTR user, const UCHAR *data, ULONG len, PCWSTR input,
                          UCHAR *secret, ULONG max, ULONG *slen) {
    UCHAR tag[TAG_LEN];
    (void)ctx; (void)input; (void)secret; (void)max;
    if (len != TAG_LEN) return STATUS_LOGON_FAILURE;
    toy_tag(KEY_ID, user, NOTHING, tag);
    if (!same(tag, data, TAG_LEN)) return STATUS_LOGON_FAILURE;
    *slen = 0; // no secret: it can't open saved keys
    DbgPrint("veilauth: testkey matched\n");
    return STATUS_SUCCESS;
}

// -----| the driver |-----

static WCHAR REGISTER_NAME[] = L"VeilRegisterSignInMethod";

static const VEIL_SIGNIN_METHOD CODE = {
    sizeof(VEIL_SIGNIN_METHOD), 1, L"testcode", L"Test code", 0, 1, CodeEnroll, CodeVerify, 0,
};
static const VEIL_SIGNIN_METHOD KEY = {
    sizeof(VEIL_SIGNIN_METHOD), 1, L"testkey", L"Test key", 1, 0, KeyEnroll, KeyVerify, 0,
};

static void DriverUnload(PVOID driver) {
    (void)driver;
    DbgPrint("veilauth: unloaded\n");
}

NTSTATUS DriverEntry(PVOID driver, PVOID registry) {
    (void)registry;
    UNICODE_STRING name = { sizeof(REGISTER_NAME) - 2, sizeof(REGISTER_NAME), REGISTER_NAME };
    REGISTER_FN reg = (REGISTER_FN)MmGetSystemRoutineAddress(&name);
    if (!reg) {
        DbgPrint("veilauth: not VEILOS (no VeilRegisterSignInMethod)\n");
        return STATUS_NOT_SUPPORTED;
    }
    // DRIVER_OBJECT.DriverUnload is at 0x68 on x64.
    *(PVOID *)((UCHAR *)driver + 0x68) = (PVOID)DriverUnload;
    NTSTATUS a = reg(&CODE);
    NTSTATUS b = reg(&KEY);
    DbgPrint("veilauth: testcode %08lx, testkey %08lx\n", (ULONG)a, (ULONG)b);
    return (a < 0 && b < 0) ? STATUS_UNSUCCESSFUL : STATUS_SUCCESS;
}
