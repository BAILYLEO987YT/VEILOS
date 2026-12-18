/* W6a test: Direct3D 11 on the GPU through d3d11.dll (WDDM_DESIGN.md W6).
 *
 * A HARDWARE device and swap chain, then what VEILOS's GPU path does so
 * far, each read back through a staging texture and checked:
 *   clear    a render target cleared to a colour
 *   upload   a texture made with initial data
 *   update   UpdateSubresource into a box, CopySubresourceRegion of a box
 *   dynamic  a dynamic buffer written through Map(WRITE_DISCARD), copied
 *   back     the swap chain's back buffer cleared
 * then 3 seconds of the window cycling colours (cleared on the GPU,
 * presented), so the GPU's work shows on screen.
 *
 *   dxg1          on the GPU (sets VEIL_D3D11=gpu for VEILOS's d3d11.dll)
 *   dxg1 trace    the same, with every driver callback logged
 *   dxg1 soft     VEILOS's software renderer (VEIL_D3D11 not set)
 *
 * On Windows the variable means nothing: Windows' own D3D11 runs it on
 * this machine's GPU, which checks the test itself.
 */
#define COBJMACROS
#include <windows.h>
#include <d3d11.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static ID3D11Device *dev;
static ID3D11DeviceContext *ctx;
static int failures;

static void result(const char *what, int ok, const char *detail) {
    printf("dxg1: %-8s %s%s%s\n", what, ok ? "pass" : "FAIL", detail[0] ? ": " : "", detail);
    if (!ok) failures++;
}

static ID3D11Texture2D *tex(int w, int h, D3D11_USAGE usage, UINT bind, UINT cpu, const void *data, UINT pitch) {
    D3D11_TEXTURE2D_DESC d = {0};
    D3D11_SUBRESOURCE_DATA s = {data, pitch, 0};
    ID3D11Texture2D *t = NULL;
    HRESULT hr;
    d.Width = w; d.Height = h; d.MipLevels = 1; d.ArraySize = 1; d.Format = DXGI_FORMAT_R8G8B8A8_UNORM;
    d.SampleDesc.Count = 1; d.Usage = usage; d.BindFlags = bind; d.CPUAccessFlags = cpu;
    hr = ID3D11Device_CreateTexture2D(dev, &d, data ? &s : NULL, &t);
    if (FAILED(hr)) printf("dxg1: CreateTexture2D %dx%d usage %d bind %#x: %#lx\n", w, h, usage, bind, (unsigned long)hr);
    return t;
}

/* `src` (w x h) through a staging texture into `out` (packed rows). */
static int read_back(ID3D11Texture2D *src, int w, int h, UINT *out) {
    ID3D11Texture2D *st = tex(w, h, D3D11_USAGE_STAGING, 0, D3D11_CPU_ACCESS_READ, NULL, 0);
    D3D11_MAPPED_SUBRESOURCE m;
    HRESULT hr;
    int y;
    if (!st) return 0;
    ID3D11DeviceContext_CopyResource(ctx, (ID3D11Resource *)st, (ID3D11Resource *)src);
    hr = ID3D11DeviceContext_Map(ctx, (ID3D11Resource *)st, 0, D3D11_MAP_READ, 0, &m);
    if (FAILED(hr)) { printf("dxg1: Map (read): %#lx\n", (unsigned long)hr); ID3D11Texture2D_Release(st); return 0; }
    for (y = 0; y < h; y++) memcpy(out + y * w, (char *)m.pData + y * m.RowPitch, w * 4);
    ID3D11DeviceContext_Unmap(ctx, (ID3D11Resource *)st, 0);
    ID3D11Texture2D_Release(st);
    return 1;
}

/* Each channel within `tol`. */
static int close_to(UINT a, UINT b, int tol) {
    int c;
    for (c = 0; c < 32; c += 8) {
        int d = (int)((a >> c) & 0xff) - (int)((b >> c) & 0xff);
        if (d < -tol || d > tol) return 0;
    }
    return 1;
}

/* How many of n pixels match `want` (want[i], or want[0] for all). */
static void compare(const char *what, const UINT *got, const UINT *want, int all_same, int n, int tol) {
    char detail[160];
    int i, good = 0, bad = -1;
    for (i = 0; i < n; i++) {
        if (close_to(got[i], want[all_same ? 0 : i], tol)) good++;
        else if (bad < 0) bad = i;
    }
    if (bad < 0) sprintf(detail, "%d pixels, first %08x", n, got[0]);
    else sprintf(detail, "%d of %d pixels; pixel %d is %08x, not %08x", good, n, bad, got[bad], want[all_same ? 0 : bad]);
    result(what, bad < 0, detail);
}

static UINT colour(const float c[4]) {
    UINT v = 0;
    int i;
    for (i = 0; i < 4; i++) v |= (UINT)(c[i] * 255.0f + 0.5f) << (i * 8);
    return v;
}

#define N 64

static void test_clear(void) {
    static UINT got[N * N];
    const float c[4] = {1.0f, 0.5f, 0.25f, 1.0f};
    UINT want = 0xff4080ff; /* 0.5 may round either way: within 1 */
    ID3D11Texture2D *t = tex(N, N, D3D11_USAGE_DEFAULT, D3D11_BIND_RENDER_TARGET, 0, NULL, 0);
    ID3D11RenderTargetView *v = NULL;
    HRESULT hr;
    if (!t) { result("clear", 0, "no texture"); return; }
    hr = ID3D11Device_CreateRenderTargetView(dev, (ID3D11Resource *)t, NULL, &v);
    if (FAILED(hr)) { result("clear", 0, "no view"); ID3D11Texture2D_Release(t); return; }
    ID3D11DeviceContext_ClearRenderTargetView(ctx, v, c);
    if (read_back(t, N, N, got)) compare("clear", got, &want, 1, N * N, 1);
    else result("clear", 0, "no read-back");
    ID3D11RenderTargetView_Release(v);
    ID3D11Texture2D_Release(t);
}

static void test_upload(void) {
    static UINT src[N * N], got[N * N];
    ID3D11Texture2D *t;
    int x, y;
    for (y = 0; y < N; y++)
        for (x = 0; x < N; x++) src[y * N + x] = 0xff000000u | (UINT)(x * 4) | (UINT)(y * 4) << 8 | (UINT)((x ^ y) * 4) << 16;
    t = tex(N, N, D3D11_USAGE_DEFAULT, D3D11_BIND_SHADER_RESOURCE, 0, src, N * 4);
    if (!t) { result("upload", 0, "no texture"); return; }
    if (read_back(t, N, N, got)) compare("upload", got, src, 0, N * N, 0);
    else result("upload", 0, "no read-back");
    ID3D11Texture2D_Release(t);
}

/* A grey texture, a 16x16 box at (8, 8) updated with a pattern, then its
 * (4, 4)-(36, 36) copied to (20, 24) of a black one. */
static void test_update(void) {
    static UINT grey[N * N], black[N * N], patch[16 * 16], want[N * N], got[N * N];
    D3D11_BOX b = {8, 8, 0, 24, 24, 1}, from = {4, 4, 0, 36, 36, 1};
    ID3D11Texture2D *a, *z;
    int x, y;
    for (x = 0; x < N * N; x++) { grey[x] = 0xff808080; black[x] = 0xff000000; }
    for (x = 0; x < 16 * 16; x++) patch[x] = 0xff000000u | (UINT)(x * 0x010307);
    a = tex(N, N, D3D11_USAGE_DEFAULT, D3D11_BIND_SHADER_RESOURCE, 0, grey, N * 4);
    z = tex(N, N, D3D11_USAGE_DEFAULT, D3D11_BIND_SHADER_RESOURCE, 0, black, N * 4);
    if (!a || !z) { result("update", 0, "no textures"); return; }
    ID3D11DeviceContext_UpdateSubresource(ctx, (ID3D11Resource *)a, 0, &b, patch, 16 * 4, 0);
    ID3D11DeviceContext_CopySubresourceRegion(ctx, (ID3D11Resource *)z, 0, 20, 24, 0, (ID3D11Resource *)a, 0, &from);
    /* What it should be: the black texture, with a's (4..36, 4..36) at (20, 24). */
    for (y = 0; y < N; y++)
        for (x = 0; x < N; x++) {
            int sx = x - 20 + 4, sy = y - 24 + 4;
            UINT v = 0xff000000;
            if (x >= 20 && x < 52 && y >= 24 && y < 56) v = (sx >= 8 && sx < 24 && sy >= 8 && sy < 24) ? patch[(sy - 8) * 16 + sx - 8] : 0xff808080;
            want[y * N + x] = v;
        }
    if (read_back(z, N, N, got)) compare("update", got, want, 0, N * N, 0);
    else result("update", 0, "no read-back");
    ID3D11Texture2D_Release(a);
    ID3D11Texture2D_Release(z);
}

static void test_dynamic(void) {
    D3D11_BUFFER_DESC d = {0};
    D3D11_MAPPED_SUBRESOURCE m;
    ID3D11Buffer *dyn = NULL, *st = NULL;
    UINT want[256], i;
    HRESULT hr;
    char detail[120];
    int bad = -1;
    for (i = 0; i < 256; i++) want[i] = i * 0x01010101u ^ 0x5a5a0000u;
    d.ByteWidth = sizeof want; d.Usage = D3D11_USAGE_DYNAMIC; d.BindFlags = D3D11_BIND_VERTEX_BUFFER; d.CPUAccessFlags = D3D11_CPU_ACCESS_WRITE;
    hr = ID3D11Device_CreateBuffer(dev, &d, NULL, &dyn);
    d.Usage = D3D11_USAGE_STAGING; d.BindFlags = 0; d.CPUAccessFlags = D3D11_CPU_ACCESS_READ;
    if (SUCCEEDED(hr)) hr = ID3D11Device_CreateBuffer(dev, &d, NULL, &st);
    if (FAILED(hr)) { sprintf(detail, "CreateBuffer %#lx", (unsigned long)hr); result("dynamic", 0, detail); goto out; }
    hr = ID3D11DeviceContext_Map(ctx, (ID3D11Resource *)dyn, 0, D3D11_MAP_WRITE_DISCARD, 0, &m);
    if (FAILED(hr)) { sprintf(detail, "Map (write) %#lx", (unsigned long)hr); result("dynamic", 0, detail); goto out; }
    memcpy(m.pData, want, sizeof want);
    ID3D11DeviceContext_Unmap(ctx, (ID3D11Resource *)dyn, 0);
    ID3D11DeviceContext_CopyResource(ctx, (ID3D11Resource *)st, (ID3D11Resource *)dyn);
    hr = ID3D11DeviceContext_Map(ctx, (ID3D11Resource *)st, 0, D3D11_MAP_READ, 0, &m);
    if (FAILED(hr)) { sprintf(detail, "Map (read) %#lx", (unsigned long)hr); result("dynamic", 0, detail); goto out; }
    for (i = 0; i < 256; i++) if (((UINT *)m.pData)[i] != want[i]) { bad = (int)i; break; }
    if (bad < 0) sprintf(detail, "%u bytes", (UINT)sizeof want);
    else sprintf(detail, "word %d is %08x, not %08x", bad, ((UINT *)m.pData)[bad], want[bad]);
    ID3D11DeviceContext_Unmap(ctx, (ID3D11Resource *)st, 0);
    result("dynamic", bad < 0, detail);
out:
    if (dyn) ID3D11Buffer_Release(dyn);
    if (st) ID3D11Buffer_Release(st);
}

static void pump(void) {
    MSG msg;
    while (PeekMessageW(&msg, NULL, 0, 0, PM_REMOVE)) { TranslateMessage(&msg); DispatchMessageW(&msg); }
}

int main(int argc, char **argv) {
    const char *mode = argc > 1 ? argv[1] : "gpu";
    WNDCLASSW wc = {0};
    HWND hwnd;
    DXGI_SWAP_CHAIN_DESC sd = {0};
    IDXGISwapChain *swap = NULL;
    D3D_FEATURE_LEVEL want[] = {D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_10_0}, got = 0;
    ID3D11Texture2D *back = NULL;
    ID3D11RenderTargetView *bv = NULL;
    static UINT px[256 * 192];
    HRESULT hr;
    int i;

    setvbuf(stdout, NULL, _IONBF, 0);
    if (!strcmp(mode, "trace")) SetEnvironmentVariableA("VEIL_D3D11", "gpu trace");
    else if (strcmp(mode, "soft")) SetEnvironmentVariableA("VEIL_D3D11", "gpu");
    printf("dxg1: %s\n", strcmp(mode, "soft") ? "on the GPU (VEIL_D3D11=gpu)" : "software");

    wc.lpfnWndProc = DefWindowProcW;
    wc.hInstance = GetModuleHandleW(NULL);
    wc.lpszClassName = L"dxg1";
    RegisterClassW(&wc);
    hwnd = CreateWindowW(L"dxg1", L"dxg1: Direct3D 11 on the GPU", WS_OVERLAPPEDWINDOW | WS_VISIBLE, 120, 120, 256 + 16, 192 + 39, NULL, NULL, wc.hInstance, NULL);
    sd.BufferDesc.Width = 256; sd.BufferDesc.Height = 192; sd.BufferDesc.Format = DXGI_FORMAT_R8G8B8A8_UNORM;
    sd.SampleDesc.Count = 1; sd.BufferUsage = DXGI_USAGE_RENDER_TARGET_OUTPUT; sd.BufferCount = 1;
    sd.OutputWindow = hwnd; sd.Windowed = TRUE; sd.SwapEffect = DXGI_SWAP_EFFECT_DISCARD;
    hr = D3D11CreateDeviceAndSwapChain(NULL, D3D_DRIVER_TYPE_HARDWARE, NULL, 0, want, 3, D3D11_SDK_VERSION, &sd, &swap, &dev, &got, &ctx);
    printf("dxg1: D3D11CreateDeviceAndSwapChain -> %#lx, feature level %#x\n", (unsigned long)hr, got);
    if (FAILED(hr)) { printf("dxg1: FAIL (no device)\n"); return 1; }

    test_clear();
    test_upload();
    test_update();
    test_dynamic();

    hr = IDXGISwapChain_GetBuffer(swap, 0, &IID_ID3D11Texture2D, (void **)&back);
    if (SUCCEEDED(hr)) hr = ID3D11Device_CreateRenderTargetView(dev, (ID3D11Resource *)back, NULL, &bv);
    if (FAILED(hr)) { result("back", 0, "no back buffer view"); }
    else {
        const float c[4] = {0.0f, 0.25f, 0.75f, 1.0f};
        UINT w = colour(c);
        ID3D11DeviceContext_ClearRenderTargetView(ctx, bv, c);
        if (read_back(back, 256, 192, px)) compare("back", px, &w, 1, 256 * 192, 1);
        else result("back", 0, "no read-back");
        hr = IDXGISwapChain_Present(swap, 0, 0);
        printf("dxg1: Present -> %#lx\n", (unsigned long)hr);
        /* 3 seconds of colours from the GPU. */
        for (i = 0; i < 90; i++) {
            float t = (float)i / 90.0f, k[4];
            k[0] = t; k[1] = 1.0f - t; k[2] = (i / 15) & 1 ? 1.0f : 0.2f; k[3] = 1.0f;
            ID3D11DeviceContext_ClearRenderTargetView(ctx, bv, k);
            IDXGISwapChain_Present(swap, 0, 0);
            pump();
            Sleep(33);
        }
        ID3D11RenderTargetView_Release(bv);
    }
    if (back) ID3D11Texture2D_Release(back);
    IDXGISwapChain_Release(swap);
    ID3D11DeviceContext_Release(ctx);
    ID3D11Device_Release(dev);
    DestroyWindow(hwnd);
    printf("dxg1: %s\n", failures ? "FAIL" : "pass");
    return failures ? 1 : 0;
}
