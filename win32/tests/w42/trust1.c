// Authenticode checks as programs make them (WIN32_DESIGN.md, wintrust):
// WinVerifyTrust on each file, then the signer's certificate through the
// WTHelper functions; and the way NVIDIA's driver loader checks its DLLs:
// CryptQueryObject, the signer info, CertFindCertificateInStore, the signer's
// name. trust1 [-f DLL] FILE...: DLL is
// where the functions come from instead of crypt32.dll and wintrust.dll,
// so VEILOS's secur32.dll can be compared with Windows' own.
#include <windows.h>
#include <wincrypt.h>
#include <wintrust.h>
#include <softpub.h>
#include <stdio.h>
#include <wchar.h>

typedef LONG (WINAPI *WVT)(HWND, GUID *, LPVOID);
typedef CRYPT_PROVIDER_DATA *(WINAPI *ProvData)(HANDLE);
typedef CRYPT_PROVIDER_SGNR *(WINAPI *ProvSigner)(CRYPT_PROVIDER_DATA *, DWORD, BOOL, DWORD);
typedef CRYPT_PROVIDER_CERT *(WINAPI *ProvCert)(CRYPT_PROVIDER_SGNR *, DWORD);
typedef BOOL (WINAPI *QueryObject)(DWORD, const void *, DWORD, DWORD, DWORD, DWORD *, DWORD *, DWORD *, HCERTSTORE *, HCRYPTMSG *, const void **);
typedef BOOL (WINAPI *MsgGetParam)(HCRYPTMSG, DWORD, DWORD, void *, DWORD *);
typedef PCCERT_CONTEXT (WINAPI *FindCert)(HCERTSTORE, DWORD, DWORD, DWORD, const void *, PCCERT_CONTEXT);
typedef DWORD (WINAPI *NameA)(PCCERT_CONTEXT, DWORD, DWORD, void *, LPSTR, DWORD);
typedef BOOL (WINAPI *FreeCert)(PCCERT_CONTEXT);
typedef BOOL (WINAPI *MsgClose)(HCRYPTMSG);
typedef BOOL (WINAPI *CloseStore)(HCERTSTORE, DWORD);
typedef PCCERT_CONTEXT (WINAPI *IssuerCert)(HCERTSTORE, PCCERT_CONTEXT, PCCERT_CONTEXT, DWORD *);

static WVT pWinVerifyTrust;
static ProvData pProvData;
static ProvSigner pProvSigner;
static ProvCert pProvCert;
static QueryObject pQueryObject;
static MsgGetParam pMsgGetParam;
static FindCert pFindCert;
static NameA pNameA;
static FreeCert pFreeCert;
static MsgClose pMsgClose;
static CloseStore pCloseStore;
static IssuerCert pIssuerCert;

static void name_of(PCCERT_CONTEXT c, DWORD type, DWORD flags, char *out) {
    out[0] = 0;
    pNameA(c, type, flags, NULL, out, 256);
}

static void verify(const wchar_t *path) {
    WINTRUST_FILE_INFO file = {sizeof file};
    WINTRUST_DATA wd = {sizeof wd};
    GUID action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    CRYPT_PROVIDER_DATA *pd;
    LONG r;
    file.pcwszFilePath = path;
    wd.dwUIChoice = WTD_UI_NONE;
    wd.fdwRevocationChecks = WTD_REVOKE_NONE;
    wd.dwUnionChoice = WTD_CHOICE_FILE;
    wd.pFile = &file;
    wd.dwStateAction = WTD_STATEACTION_VERIFY;
    r = pWinVerifyTrust(NULL, &action, &wd);
    printf("trust1:   WinVerifyTrust -> %#lx\n", r);
    pd = pProvData(wd.hWVTStateData);
    if (pd) {
        CRYPT_PROVIDER_SGNR *s = pProvSigner(pd, 0, FALSE, 0);
        printf("trust1:   signers %lu\n", pd->csSigners);
        if (s) {
            DWORD i;
            printf("trust1:   signer: %lu certificate(s), digest %s\n", s->csCertChain, s->psSigner ? s->psSigner->HashAlgorithm.pszObjId : "?");
            for (i = 0; i < s->csCertChain; i++) {
                CRYPT_PROVIDER_CERT *c = pProvCert(s, i);
                char n[256];
                if (!c || !c->pCert) continue;
                name_of(c->pCert, CERT_NAME_SIMPLE_DISPLAY_TYPE, 0, n);
                printf("trust1:     %lu: %s%s\n", i, n, c->fTrustedRoot ? " (trusted root)" : "");
            }
        }
    }
    wd.dwStateAction = WTD_STATEACTION_CLOSE;
    pWinVerifyTrust(NULL, &action, &wd);
}

// NVIDIA's loader's check (nvldumdx.dll).
static void nvidia_way(const wchar_t *path) {
    DWORD enc = 0, content = 0, format = 0, size = 0, count = 0, cs = sizeof count;
    HCERTSTORE store = NULL;
    HCRYPTMSG msg = NULL;
    CMSG_SIGNER_INFO *si;
    CERT_INFO ci = {0};
    PCCERT_CONTEXT cert, issuer;
    char n[256], sn[256];
    DWORD flags = CERT_STORE_SIGNATURE_FLAG | CERT_STORE_TIME_VALIDITY_FLAG;
    if (!pQueryObject(CERT_QUERY_OBJECT_FILE, path, CERT_QUERY_CONTENT_FLAG_PKCS7_SIGNED_EMBED, CERT_QUERY_FORMAT_FLAG_BINARY, 0, &enc, &content, &format, &store, &msg, NULL)) {
        printf("trust1:   CryptQueryObject failed: %#lx\n", GetLastError());
        return;
    }
    printf("trust1:   CryptQueryObject: encoding %#lx content %lu format %lu\n", enc, content, format);
    pMsgGetParam(msg, CMSG_SIGNER_COUNT_PARAM, 0, &count, &cs);
    pMsgGetParam(msg, CMSG_SIGNER_INFO_PARAM, 0, NULL, &size);
    si = (CMSG_SIGNER_INFO *)LocalAlloc(LPTR, size);
    if (!pMsgGetParam(msg, CMSG_SIGNER_INFO_PARAM, 0, si, &size)) {
        printf("trust1:   signer info failed: %#lx\n", GetLastError());
        return;
    }
    printf("trust1:   %lu signer(s); signer 0: %s / %s, %lu auth attr(s), %lu unauth, serial %lu bytes, issuer %lu bytes, signature %lu bytes\n",
        count, si->HashAlgorithm.pszObjId, si->HashEncryptionAlgorithm.pszObjId, si->AuthAttrs.cAttr, si->UnauthAttrs.cAttr,
        si->SerialNumber.cbData, si->Issuer.cbData, si->EncryptedHash.cbData);
    ci.Issuer = si->Issuer;
    ci.SerialNumber = si->SerialNumber;
    cert = pFindCert(store, X509_ASN_ENCODING | PKCS_7_ASN_ENCODING, 0, CERT_FIND_SUBJECT_CERT, &ci, NULL);
    if (!cert) {
        printf("trust1:   signer certificate not found: %#lx\n", GetLastError());
    } else {
        SYSTEMTIME a, b;
        name_of(cert, CERT_NAME_SIMPLE_DISPLAY_TYPE, 0, sn);
        printf("trust1:   signer: %s", sn);
        name_of(cert, CERT_NAME_SIMPLE_DISPLAY_TYPE, CERT_NAME_ISSUER_FLAG, n);
        printf("; issuer: %s\n", n);
        name_of(cert, CERT_NAME_RDN_TYPE, 0, n);
        printf("trust1:   subject: %s\n", n);
        FileTimeToSystemTime(&cert->pCertInfo->NotBefore, &a);
        FileTimeToSystemTime(&cert->pCertInfo->NotAfter, &b);
        printf("trust1:   valid %04u-%02u-%02u %02u:%02u to %04u-%02u-%02u %02u:%02u, key %s (%lu bytes), %lu extension(s)\n",
            a.wYear, a.wMonth, a.wDay, a.wHour, a.wMinute, b.wYear, b.wMonth, b.wDay, b.wHour, b.wMinute,
            cert->pCertInfo->SubjectPublicKeyInfo.Algorithm.pszObjId, cert->pCertInfo->SubjectPublicKeyInfo.PublicKey.cbData, cert->pCertInfo->cExtension);
        printf("trust1:   loader's test (name starts \"NVIDIA \"): %s\n", strncmp(sn, "NVIDIA ", 7) == 0 ? "pass" : "fail");
        issuer = pIssuerCert(store, cert, NULL, &flags);
        if (issuer) {
            name_of(issuer, CERT_NAME_SIMPLE_DISPLAY_TYPE, 0, n);
            printf("trust1:   issuer in store: %s, flags left %#lx\n", n, flags);
            pFreeCert(issuer);
        } else {
            printf("trust1:   issuer not in store: %#lx\n", GetLastError());
        }
        pFreeCert(cert);
    }
    LocalFree(si);
    pMsgClose(msg);
    pCloseStore(store, 0);
}

int wmain(int argc, wchar_t **argv) {
    HMODULE crypt32, wintrust;
    int i = 1;
    setvbuf(stdout, NULL, _IONBF, 0);
    if (argc > 2 && !wcscmp(argv[1], L"-f")) {
        crypt32 = wintrust = LoadLibraryW(argv[2]);
        printf("trust1: functions from %ls: %s\n", argv[2], crypt32 ? "loaded" : "failed");
        i = 3;
    } else {
        crypt32 = LoadLibraryW(L"crypt32.dll");
        wintrust = LoadLibraryW(L"wintrust.dll");
        printf("trust1: functions from crypt32.dll and wintrust.dll\n");
    }
    if (!crypt32 || !wintrust) return 1;
    pWinVerifyTrust = (WVT)GetProcAddress(wintrust, "WinVerifyTrust");
    pProvData = (ProvData)GetProcAddress(wintrust, "WTHelperProvDataFromStateData");
    pProvSigner = (ProvSigner)GetProcAddress(wintrust, "WTHelperGetProvSignerFromChain");
    pProvCert = (ProvCert)GetProcAddress(wintrust, "WTHelperGetProvCertFromChain");
    pQueryObject = (QueryObject)GetProcAddress(crypt32, "CryptQueryObject");
    pMsgGetParam = (MsgGetParam)GetProcAddress(crypt32, "CryptMsgGetParam");
    pFindCert = (FindCert)GetProcAddress(crypt32, "CertFindCertificateInStore");
    pNameA = (NameA)GetProcAddress(crypt32, "CertGetNameStringA");
    pFreeCert = (FreeCert)GetProcAddress(crypt32, "CertFreeCertificateContext");
    pMsgClose = (MsgClose)GetProcAddress(crypt32, "CryptMsgClose");
    pCloseStore = (CloseStore)GetProcAddress(crypt32, "CertCloseStore");
    pIssuerCert = (IssuerCert)GetProcAddress(crypt32, "CertGetIssuerCertificateFromStore");
    if (!pWinVerifyTrust || !pProvData || !pProvSigner || !pProvCert || !pQueryObject || !pMsgGetParam || !pFindCert || !pNameA || !pFreeCert || !pMsgClose || !pCloseStore || !pIssuerCert) {
        printf("trust1: a function is missing\n");
        return 1;
    }
    for (; i < argc; i++) {
        const wchar_t *f = wcsrchr(argv[i], L'\\');
        printf("trust1: %ls\n", f ? f + 1 : argv[i]);
        verify(argv[i]);
        nvidia_way(argv[i]);
    }
    printf("trust1: done\n");
    return 0;
}
