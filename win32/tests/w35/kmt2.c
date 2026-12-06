// The D3D11 user-mode driver of the first hardware adapter, opened as the
// D3D runtime opens it: LoadLibrary the DLL the adapter names
// (KMTQAITYPE_UMDRIVERNAME), OpenAdapter10_2 with the runtime's adapter
// callbacks (answered here through D3DKMT), then GetSupportedVersions and
// CloseAdapter. Each callback the driver makes is printed.
#include <windows.h>
#include <stdio.h>
#include <stdlib.h>
#include <d3dkmthk.h>
#include <d3d10umddi.h>

static D3DKMT_HANDLE g_adapter;
static int g_calls;

static void dump(const void *p, UINT size) {
    const unsigned *u = (const unsigned *)p;
    UINT n = size / 4 < 8 ? size / 4 : 8;
    for (UINT i = 0; i < n; i++) printf(" %08x", u[i]);
}

static UINT used(const void *p, UINT size) {
    const unsigned char *b = (const unsigned char *)p;
    while (size && !b[size - 1]) size--;
    return size;
}

static HRESULT APIENTRY QueryAdapterInfoCb(HANDLE rt, const D3DDDICB_QUERYADAPTERINFO *q) {
    D3DKMT_QUERYADAPTERINFO k = {0};
    NTSTATUS st;
    printf("kmt2:   callback QueryAdapterInfo (%u bytes), driver sends:", q->PrivateDriverDataSize);
    dump(q->pPrivateDriverData, q->PrivateDriverDataSize);
    printf("\n");
    g_calls++;
    k.hAdapter = g_adapter;
    k.Type = KMTQAITYPE_UMDRIVERPRIVATE;
    k.pPrivateDriverData = q->pPrivateDriverData;
    k.PrivateDriverDataSize = q->PrivateDriverDataSize;
    st = D3DKMTQueryAdapterInfo(&k);
    printf("kmt2:     -> %#lx, %u bytes back:", st, used(q->pPrivateDriverData, q->PrivateDriverDataSize));
    dump(q->pPrivateDriverData, q->PrivateDriverDataSize);
    printf("\n");
    return st >= 0 ? S_OK : E_FAIL;
}

static HRESULT APIENTRY GetMultisampleMethodListCb(HANDLE rt, D3DDDICB_GETMULTISAMPLEMETHODLIST *l) {
    printf("kmt2:   callback GetMultisampleMethodList: not answered\n");
    g_calls++;
    return E_NOTIMPL;
}

// Type 0 (D3DDDI_QUERYADAPTERTYPE_DRIVERPRIVATE) is the same request as
// pfnQueryAdapterInfoCb; others aren't answered.
static HRESULT APIENTRY QueryAdapterInfoCb2(HANDLE rt, const D3DDDICB_QUERYADAPTERINFO2 *q) {
    D3DDDICB_QUERYADAPTERINFO one;
    if (q->QueryType != 0) {
        printf("kmt2:   callback QueryAdapterInfo2 type %u (%u bytes): not answered\n", q->QueryType, q->PrivateDriverDataSize);
        g_calls++;
        return E_NOTIMPL;
    }
    printf("kmt2:   (QueryAdapterInfo2, type 0)\n");
    one.pPrivateDriverData = q->pPrivateDriverData;
    one.PrivateDriverDataSize = q->PrivateDriverDataSize;
    return QueryAdapterInfoCb(rt, &one);
}

// kmt2 [DLL] [trace]: DLL is the user-mode driver to load instead of the
// one the adapter names; "trace" turns on VEILOS's log of this process's
// system calls (ntdll's VeilSysInfo, op 3) before it loads.
int wmain(int argc, wchar_t **argv) {
    const wchar_t *dll = NULL;
    int trace = 0;
    D3DKMT_ADAPTERINFO list[16];
    D3DKMT_ENUMADAPTERS2 e = {16, list};
    D3DKMT_UMDFILENAMEINFO name = {0};
    D3DKMT_QUERYADAPTERINFO q = {0};
    D3DDDI_ADAPTERCALLBACKS cb = {0};
    D3D10_2DDI_ADAPTERFUNCS funcs = {0};
    D3D10DDIARG_OPENADAPTER open = {0};
    PFND3D10DDI_OPENADAPTER openAdapter;
    HMODULE umd;
    NTSTATUS st;
    HRESULT hr;
    UINT i;
    int rt = 0x1234;

    setvbuf(stdout, NULL, _IONBF, 0);
    for (i = 1; i < (UINT)argc; i++) {
        if (!wcscmp(argv[i], L"trace")) trace = 1;
        else dll = argv[i];
    }

    st = D3DKMTEnumAdapters2(&e);
    printf("kmt2: EnumAdapters2 -> %#lx, %u adapter(s)\n", st, e.NumAdapters);
    if (st < 0) return 1;
    // The first adapter that renders and has a D3D11 user-mode driver.
    for (i = 0; i < e.NumAdapters && !g_adapter; i++) {
        D3DKMT_ADAPTERTYPE t = {0};
        q.hAdapter = list[i].hAdapter;
        q.Type = KMTQAITYPE_ADAPTERTYPE;
        q.pPrivateDriverData = &t;
        q.PrivateDriverDataSize = sizeof t;
        if (D3DKMTQueryAdapterInfo(&q) < 0 || !t.RenderSupported || t.SoftwareDevice) continue;
        name.Version = KMTUMDVERSION_DX11;
        q.Type = KMTQAITYPE_UMDRIVERNAME;
        q.pPrivateDriverData = &name;
        q.PrivateDriverDataSize = sizeof name;
        if (D3DKMTQueryAdapterInfo(&q) >= 0) g_adapter = list[i].hAdapter;
    }
    if (!g_adapter) { printf("kmt2: no hardware adapter with a D3D11 driver\n"); return 1; }
    {
        const wchar_t *file = wcsrchr(name.UmdFileName, L'\\');
        printf("kmt2: user-mode driver %ls\n", file ? file + 1 : name.UmdFileName);
    }
    if (dll) {
        wcsncpy(name.UmdFileName, dll, MAX_PATH - 1);
        printf("kmt2: loading %ls instead\n", dll);
    }
    if (trace) {
        typedef LONG (WINAPI *SysInfo)(ULONG64, ULONG64, ULONG64);
        SysInfo f = (SysInfo)GetProcAddress(GetModuleHandleW(L"ntdll.dll"), "VeilSysInfo");
        printf("kmt2: system call trace %s\n", f &&f(3, 0, 0) >= 0 ? "on" : "not available (not VEILOS)");
    }
    umd = LoadLibraryW(name.UmdFileName);
    printf("kmt2: LoadLibrary -> %s (error %lu)\n", umd ? "loaded" : "failed", umd ? 0 : GetLastError());
    if (!umd) return 1;
    openAdapter = (PFND3D10DDI_OPENADAPTER)GetProcAddress(umd, "OpenAdapter10_2");
    printf("kmt2: OpenAdapter10_2 %s\n", openAdapter ? "found" : "missing");
    if (!openAdapter) return 1;

    cb.pfnQueryAdapterInfoCb = QueryAdapterInfoCb;
    cb.pfnGetMultisampleMethodListCb = GetMultisampleMethodListCb;
    cb.pfnQueryAdapterInfoCb2 = QueryAdapterInfoCb2;
    open.hRTAdapter.handle = &rt;
    open.Interface = D3D11_0_DDI_INTERFACE_VERSION;
    open.Version = (UINT)(D3D11_0_DDI_SUPPORTED & 0xFFFFFFFF);
    open.pAdapterCallbacks = &cb;
    open.pAdapterFuncs_2 = &funcs;
    hr = openAdapter(&open);
    printf("kmt2: OpenAdapter10_2 -> %#lx after %d callback(s), adapter %s\n", hr, g_calls, open.hAdapter.pDrvPrivate ? "made" : "none");
    if (FAILED(hr)) return 1;
    if (funcs.pfnGetSupportedVersions) {
        // Each version: the DDI interface version (major << 16 | minor) in
        // the top 32 bits, its build version in bits 16-31.
        UINT32 n = 0;
        UINT64 *v = NULL;
        hr = funcs.pfnGetSupportedVersions(open.hAdapter, &n, NULL);
        if (SUCCEEDED(hr) && n) {
            v = (UINT64 *)calloc(n, sizeof *v);
            hr = v ? funcs.pfnGetSupportedVersions(open.hAdapter, &n, v) : E_OUTOFMEMORY;
        }
        printf("kmt2: GetSupportedVersions -> %#lx, %u version(s):", hr, n);
        for (i = 0; SUCCEEDED(hr) && v && i < n; i++) printf(" %u.%u/%u", (UINT)(v[i] >> 48), (UINT)(v[i] >> 32) & 0xFFFF, (UINT)(v[i] >> 16) & 0xFFFF);
        printf("\n");
        free(v);
    }
    if (funcs.pfnCloseAdapter) {
        hr = funcs.pfnCloseAdapter(open.hAdapter);
        printf("kmt2: CloseAdapter -> %#lx\n", hr);
    }
    printf("kmt2: done\n");
    return 0;
}
