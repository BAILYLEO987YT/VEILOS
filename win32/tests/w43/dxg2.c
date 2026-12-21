/* W6c test: Direct3D 11 queries on the GPU (WDDM_DESIGN.md W6).
 *
 * On a 64x64 render target, each checked against what Direct3D defines:
 *   event       an event query completes and reads TRUE
 *   occlusion   a quad over the whole target passes 4096 samples, one
 *               over its left half 2048
 *   predicate   a draw predicated on a predicate over a draw outside the
 *               target is skipped; one over a visible draw isn't
 *   stats       pipeline statistics of a two-triangle draw: 6 vertices,
 *               2 primitives in and out of the clipper, 4096 or more
 *               pixel shader runs
 *   timestamp   two timestamps in a disjoint query: a frequency, and the
 *               second not before the first
 *
 *   dxg2          on the GPU (sets VEIL_D3D11=gpu for VEILOS's d3d11.dll)
 *   dxg2 trace    the same, with every driver callback logged
 *
 * On Windows the variable means nothing: Windows' own D3D11 runs it on
 * this machine's GPU (`dxg2 warp`: on WARP), which checks the test itself.
 * VEILOS's software renderer doesn't really count, so this is for GPUs.
 */
#define COBJMACROS
#include <windows.h>
#include <d3d11.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "build/dxg2_vs40_main.h"
#include "build/dxg2_ps40_main.h"

static ID3D11Device *dev;
static ID3D11DeviceContext *ctx;
static ID3D11Texture2D *target, *staging;
static ID3D11RenderTargetView *rtv;
static ID3D11Buffer *colour;
static int failures;

static void result(const char *what, int ok, const char *detail)
{
    printf("dxg2: %-9s %s%s%s\n", what, ok ? "pass" : "FAIL", detail[0] ? ": " : "", detail);
    if (!ok) failures++;
}

static ID3D11Query *query(D3D11_QUERY kind)
{
    D3D11_QUERY_DESC d = {kind, 0};
    ID3D11Query *q = NULL;
    HRESULT hr = ID3D11Device_CreateQuery(dev, &d, &q);
    if (FAILED(hr)) printf("dxg2: CreateQuery(%d): 0x%lx\n", (int)kind, (unsigned long)hr);
    return q;
}

/* GetData until it's there (S_OK), for up to 2 seconds. */
static int wait_data(ID3D11Asynchronous *q, void *data, UINT size)
{
    DWORD start = GetTickCount();
    HRESULT hr;
    while ((hr = ID3D11DeviceContext_GetData(ctx, q, data, size, 0)) == S_FALSE) {
        if (GetTickCount() - start > 2000) {
            printf("dxg2: GetData still not ready after 2 s\n");
            return 0;
        }
        Sleep(1);
    }
    if (hr != S_OK) printf("dxg2: GetData: 0x%lx\n", (unsigned long)hr);
    return hr == S_OK;
}

/* A quad from (x0, y0) to (x1, y1) in clip space, in one colour. */
static void quad(float x0, float y0, float x1, float y1, float r, float g, float b)
{
    float v[12] = {x0, y1, x1, y1, x1, y0, x0, y1, x1, y0, x0, y0};
    float c[4] = {r, g, b, 1};
    D3D11_BUFFER_DESC d = {sizeof v, D3D11_USAGE_DEFAULT, D3D11_BIND_VERTEX_BUFFER, 0, 0, 0};
    D3D11_SUBRESOURCE_DATA s = {v, 0, 0};
    ID3D11Buffer *vb = NULL;
    UINT stride = 8, off = 0;
    ID3D11Device_CreateBuffer(dev, &d, &s, &vb);
    ID3D11DeviceContext_UpdateSubresource(ctx, (ID3D11Resource *)colour, 0, NULL, c, 0, 0);
    ID3D11DeviceContext_IASetVertexBuffers(ctx, 0, 1, &vb, &stride, &off);
    ID3D11DeviceContext_Draw(ctx, 6, 0);
    ID3D11Buffer_Release(vb);
}

/* The target's pixel at (x, y), as 0xAABBGGRR. */
static DWORD pixel(int x, int y)
{
    D3D11_MAPPED_SUBRESOURCE m;
    DWORD p = 0;
    ID3D11DeviceContext_CopyResource(ctx, (ID3D11Resource *)staging, (ID3D11Resource *)target);
    if (SUCCEEDED(ID3D11DeviceContext_Map(ctx, (ID3D11Resource *)staging, 0, D3D11_MAP_READ, 0, &m))) {
        p = *(DWORD *)((BYTE *)m.pData + y * m.RowPitch + x * 4);
        ID3D11DeviceContext_Unmap(ctx, (ID3D11Resource *)staging, 0);
    }
    return p;
}

static void clear(void)
{
    float black[4] = {0, 0, 0, 1};
    ID3D11DeviceContext_ClearRenderTargetView(ctx, rtv, black);
}

int main(int argc, char **argv)
{
    D3D_FEATURE_LEVEL want[2] = {D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_10_0}, got;
    D3D_DRIVER_TYPE driver = D3D_DRIVER_TYPE_HARDWARE;
    D3D11_INPUT_ELEMENT_DESC e = {"POSITION", 0, DXGI_FORMAT_R32G32_FLOAT, 0, 0, D3D11_INPUT_PER_VERTEX_DATA, 0};
    D3D11_TEXTURE2D_DESC td = {64, 64, 1, 1, DXGI_FORMAT_R8G8B8A8_UNORM, {1, 0}, D3D11_USAGE_DEFAULT, D3D11_BIND_RENDER_TARGET, 0, 0};
    D3D11_BUFFER_DESC cd = {16, D3D11_USAGE_DEFAULT, D3D11_BIND_CONSTANT_BUFFER, 0, 0, 0};
    D3D11_VIEWPORT vp = {0, 0, 64, 64, 0, 1};
    ID3D11VertexShader *vs;
    ID3D11PixelShader *ps;
    ID3D11InputLayout *layout;
    char detail[160];
    HRESULT hr;

    setvbuf(stdout, NULL, _IONBF, 0);
    if (argc > 1 && strcmp(argv[1], "warp") == 0) {
        driver = D3D_DRIVER_TYPE_WARP;
    } else {
        char opts[64] = "gpu";
        if (argc > 1) snprintf(opts, sizeof opts, "gpu %s", argv[1]);
        SetEnvironmentVariableA("VEIL_D3D11", opts);
    }
    hr = D3D11CreateDevice(NULL, driver, NULL, 0, want, 2, D3D11_SDK_VERSION, &dev, &got, &ctx);
    if (FAILED(hr)) {
        printf("dxg2: no device: 0x%lx\ndxg2: FAIL\n", (unsigned long)hr);
        return 1;
    }
    ID3D11Device_CreateTexture2D(dev, &td, NULL, &target);
    ID3D11Device_CreateRenderTargetView(dev, (ID3D11Resource *)target, NULL, &rtv);
    td.Usage = D3D11_USAGE_STAGING; td.BindFlags = 0; td.CPUAccessFlags = D3D11_CPU_ACCESS_READ;
    ID3D11Device_CreateTexture2D(dev, &td, NULL, &staging);
    ID3D11Device_CreateBuffer(dev, &cd, NULL, &colour);
    ID3D11Device_CreateVertexShader(dev, vs40_main, sizeof vs40_main, NULL, &vs);
    ID3D11Device_CreatePixelShader(dev, ps40_main, sizeof ps40_main, NULL, &ps);
    ID3D11Device_CreateInputLayout(dev, &e, 1, vs40_main, sizeof vs40_main, &layout);
    ID3D11DeviceContext_OMSetRenderTargets(ctx, 1, &rtv, NULL);
    ID3D11DeviceContext_RSSetViewports(ctx, 1, &vp);
    ID3D11DeviceContext_IASetInputLayout(ctx, layout);
    ID3D11DeviceContext_IASetPrimitiveTopology(ctx, D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
    ID3D11DeviceContext_VSSetShader(ctx, vs, NULL, 0);
    ID3D11DeviceContext_PSSetShader(ctx, ps, NULL, 0);
    ID3D11DeviceContext_PSSetConstantBuffers(ctx, 0, 1, &colour);

    /* An event. */
    {
        ID3D11Query *q = query(D3D11_QUERY_EVENT);
        BOOL done = FALSE;
        clear();
        quad(-1, -1, 1, 1, 0, 0, 1);
        ID3D11DeviceContext_End(ctx, (ID3D11Asynchronous *)q);
        result("event", q && wait_data((ID3D11Asynchronous *)q, &done, sizeof done) && done, "");
        if (q) ID3D11Query_Release(q);
    }

    /* Occlusion: the whole target, then its left half. */
    {
        ID3D11Query *q = query(D3D11_QUERY_OCCLUSION);
        UINT64 all = 0, half = 0;
        int ok = q != NULL;
        clear();
        if (q) {
            ID3D11DeviceContext_Begin(ctx, (ID3D11Asynchronous *)q);
            quad(-1, -1, 1, 1, 0, 1, 0);
            ID3D11DeviceContext_End(ctx, (ID3D11Asynchronous *)q);
            ok = wait_data((ID3D11Asynchronous *)q, &all, sizeof all);
            ID3D11DeviceContext_Begin(ctx, (ID3D11Asynchronous *)q);
            quad(-1, -1, 0, 1, 1, 0, 0);
            ID3D11DeviceContext_End(ctx, (ID3D11Asynchronous *)q);
            ok = ok && wait_data((ID3D11Asynchronous *)q, &half, sizeof half);
            ID3D11Query_Release(q);
        }
        snprintf(detail, sizeof detail, "%llu and %llu samples", (unsigned long long)all, (unsigned long long)half);
        result("occlusion", ok && all == 4096 && half == 2048, detail);
    }

    /* Predication: skipped after a draw that passed nothing, not after one
     * that passed something. */
    {
        D3D11_QUERY_DESC d = {D3D11_QUERY_OCCLUSION_PREDICATE, 0};
        ID3D11Predicate *hidden = NULL, *shown = NULL;
        DWORD skipped, drawn;
        ID3D11Device_CreatePredicate(dev, &d, &hidden);
        ID3D11Device_CreatePredicate(dev, &d, &shown);
        clear();
        if (hidden && shown) {
            ID3D11DeviceContext_Begin(ctx, (ID3D11Asynchronous *)hidden);
            quad(2, 2, 3, 3, 1, 1, 1);
            ID3D11DeviceContext_End(ctx, (ID3D11Asynchronous *)hidden);
            ID3D11DeviceContext_Begin(ctx, (ID3D11Asynchronous *)shown);
            quad(-1, -1, -0.5f, -0.5f, 0, 0, 1);
            ID3D11DeviceContext_End(ctx, (ID3D11Asynchronous *)shown);
            ID3D11DeviceContext_SetPredication(ctx, hidden, FALSE);
            quad(-1, 0, 1, 1, 1, 0, 0);
            ID3D11DeviceContext_SetPredication(ctx, shown, FALSE);
            quad(-1, -0.5f, 1, 0, 0, 1, 0);
            ID3D11DeviceContext_SetPredication(ctx, NULL, FALSE);
        }
        skipped = pixel(32, 8);
        drawn = pixel(32, 40);
        snprintf(detail, sizeof detail, "top %08lx (black: skipped), lower middle %08lx (green: drawn)", (unsigned long)skipped, (unsigned long)drawn);
        result("predicate", hidden && shown && skipped == 0xff000000 && drawn == 0xff00ff00, detail);
        if (hidden) ID3D11Predicate_Release(hidden);
        if (shown) ID3D11Predicate_Release(shown);
    }

    /* Pipeline statistics. */
    {
        ID3D11Query *q = query(D3D11_QUERY_PIPELINE_STATISTICS);
        D3D11_QUERY_DATA_PIPELINE_STATISTICS s;
        int ok = q != NULL;
        memset(&s, 0, sizeof s);
        clear();
        if (q) {
            ID3D11DeviceContext_Begin(ctx, (ID3D11Asynchronous *)q);
            quad(-1, -1, 1, 1, 1, 1, 0);
            ID3D11DeviceContext_End(ctx, (ID3D11Asynchronous *)q);
            ok = wait_data((ID3D11Asynchronous *)q, &s, sizeof s);
            ID3D11Query_Release(q);
        }
        snprintf(detail, sizeof detail, "IA %llu vertices %llu primitives, VS %llu, clipper %llu in %llu out, PS %llu",
            (unsigned long long)s.IAVertices, (unsigned long long)s.IAPrimitives, (unsigned long long)s.VSInvocations,
            (unsigned long long)s.CInvocations, (unsigned long long)s.CPrimitives, (unsigned long long)s.PSInvocations);
        result("stats", ok && s.IAVertices == 6 && s.IAPrimitives == 2 && s.VSInvocations >= 4 && s.VSInvocations <= 6 &&
            s.CInvocations == 2 && s.CPrimitives >= 2 && s.PSInvocations >= 4096, detail);
    }

    /* Timestamps. */
    {
        ID3D11Query *dj = query(D3D11_QUERY_TIMESTAMP_DISJOINT), *t0 = query(D3D11_QUERY_TIMESTAMP), *t1 = query(D3D11_QUERY_TIMESTAMP);
        D3D11_QUERY_DATA_TIMESTAMP_DISJOINT d = {0, TRUE};
        UINT64 a = 0, b = 0;
        int ok = dj && t0 && t1;
        if (ok) {
            ID3D11DeviceContext_Begin(ctx, (ID3D11Asynchronous *)dj);
            ID3D11DeviceContext_End(ctx, (ID3D11Asynchronous *)t0);
            quad(-1, -1, 1, 1, 1, 0, 1);
            ID3D11DeviceContext_End(ctx, (ID3D11Asynchronous *)t1);
            ID3D11DeviceContext_End(ctx, (ID3D11Asynchronous *)dj);
            ok = wait_data((ID3D11Asynchronous *)dj, &d, sizeof d) && wait_data((ID3D11Asynchronous *)t0, &a, sizeof a) &&
                wait_data((ID3D11Asynchronous *)t1, &b, sizeof b);
        }
        snprintf(detail, sizeof detail, "frequency %llu Hz, %s, %llu ticks apart", (unsigned long long)d.Frequency,
            d.Disjoint ? "disjoint" : "not disjoint", (unsigned long long)(b - a));
        result("timestamp", ok && d.Frequency != 0 && b >= a, detail);
        if (dj) ID3D11Query_Release(dj);
        if (t0) ID3D11Query_Release(t0);
        if (t1) ID3D11Query_Release(t1);
    }

    ID3D11DeviceContext_ClearState(ctx);
    ID3D11InputLayout_Release(layout);
    ID3D11PixelShader_Release(ps);
    ID3D11VertexShader_Release(vs);
    ID3D11Buffer_Release(colour);
    ID3D11Texture2D_Release(staging);
    ID3D11RenderTargetView_Release(rtv);
    ID3D11Texture2D_Release(target);
    ID3D11DeviceContext_Release(ctx);
    ID3D11Device_Release(dev);
    printf("dxg2: %s\n", failures ? "FAIL" : "pass");
    return failures != 0;
}
