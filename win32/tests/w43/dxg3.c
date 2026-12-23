/* W6f test: unordered access views in draws, append buffers' counts
 * (WDDM_DESIGN.md W6). Each on a 64x64 target or image:
 *   count     a pixel shader adds 1 to a raw buffer for each pixel, while
 *             it draws to a render target too
 *   image     a pixel shader writes a texture with no render target set;
 *             the next draw reads it through a shader resource view
 *   mip       a draw reads a texture's level 0, just written, and writes
 *             its level 1
 *   csmip     the same with compute shaders
 *   append    a pixel shader's append buffer: the count starts as given,
 *             goes on over draws, and starts again when given again
 *   compute   the same with a compute shader
 *   deferred  the same recorded on a deferred context
 *   stream    stream output starts again when the same offset is given
 *             again, and goes on when it isn't
 *   binding   what setting render targets or views takes off
 *
 *   dxg3          on the GPU (sets VEIL_D3D11=gpu for VEILOS's d3d11.dll)
 *   dxg3 trace    the same, with every driver callback logged
 *
 * On Windows its own D3D11 runs it on this machine's GPU (`dxg3 warp`: on
 * WARP), which checks the test itself. VEILOS's software renderer has no
 * unordered access views in draws, so this is for GPUs.
 */
#define COBJMACROS
#include <windows.h>
#include <d3d11.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "build/dxg3_vs50_main.h"
#include "build/dxg3_ps50_count.h"
#include "build/dxg3_ps50_image.h"
#include "build/dxg3_ps50_read.h"
#include "build/dxg3_ps50_mip.h"
#include "build/dxg3_ps50_append.h"
#include "build/dxg3_cs50_append.h"
#include "build/dxg3_cs50_fill.h"
#include "build/dxg3_cs50_mip.h"

#define KEEP ((UINT)-1)

static ID3D11Device *dev;
static ID3D11DeviceContext *ctx;
static ID3D11Texture2D *target, *staging;
static ID3D11RenderTargetView *rtv;
static ID3D11VertexShader *vs;
static ID3D11InputLayout *layout;
static ID3D11Buffer *whole, *left;
static int failures;

static void result(const char *what, int ok, const char *detail)
{
    printf("dxg3: %-9s %s%s%s\n", what, ok ? "pass" : "FAIL", detail[0] ? ": " : "", detail);
    if (!ok) failures++;
}

static void check(const char *what, HRESULT hr)
{
    if (FAILED(hr)) {
        printf("dxg3: %s: 0x%lx\ndxg3: FAIL\n", what, (unsigned long)hr);
        exit(1);
    }
}

static ID3D11Buffer *buffer(UINT size, D3D11_USAGE usage, UINT bind, UINT misc, UINT stride, const void *data)
{
    D3D11_BUFFER_DESC d = {size, usage, bind, usage == D3D11_USAGE_STAGING ? D3D11_CPU_ACCESS_READ : 0, misc, stride};
    D3D11_SUBRESOURCE_DATA s = {data, 0, 0};
    ID3D11Buffer *b = NULL;
    check("CreateBuffer", ID3D11Device_CreateBuffer(dev, &d, data ? &s : NULL, &b));
    return b;
}

static ID3D11PixelShader *pixel_shader(const void *code, SIZE_T size)
{
    ID3D11PixelShader *p = NULL;
    check("CreatePixelShader", ID3D11Device_CreatePixelShader(dev, code, size, NULL, &p));
    return p;
}

static void viewport(ID3D11DeviceContext *c, float size)
{
    D3D11_VIEWPORT vp = {0, 0, size, size, 0, 1};
    ID3D11DeviceContext_RSSetViewports(c, 1, &vp);
}

/* What every draw needs. */
static void setup(ID3D11DeviceContext *c)
{
    viewport(c, 64);
    ID3D11DeviceContext_IASetInputLayout(c, layout);
    ID3D11DeviceContext_IASetPrimitiveTopology(c, D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
    ID3D11DeviceContext_VSSetShader(c, vs, NULL, 0);
}

static void quad(ID3D11DeviceContext *c, ID3D11Buffer *vb, ID3D11PixelShader *ps)
{
    UINT stride = 8, off = 0;
    ID3D11DeviceContext_PSSetShader(c, ps, NULL, 0);
    ID3D11DeviceContext_IASetVertexBuffers(c, 0, 1, &vb, &stride, &off);
    ID3D11DeviceContext_Draw(c, 6, 0);
}

static void clear(void)
{
    float black[4] = {0, 0, 0, 1};
    ID3D11DeviceContext_ClearRenderTargetView(ctx, rtv, black);
}

/* How many of the target's pixels are `want` (0xAABBGGRR). */
static int pixels(DWORD want)
{
    D3D11_MAPPED_SUBRESOURCE m;
    int x, y, n = 0;
    ID3D11DeviceContext_CopyResource(ctx, (ID3D11Resource *)staging, (ID3D11Resource *)target);
    if (SUCCEEDED(ID3D11DeviceContext_Map(ctx, (ID3D11Resource *)staging, 0, D3D11_MAP_READ, 0, &m))) {
        for (y = 0; y < 64; y++)
            for (x = 0; x < 64; x++)
                n += ((DWORD *)((BYTE *)m.pData + y * m.RowPitch))[x] == want;
        ID3D11DeviceContext_Unmap(ctx, (ID3D11Resource *)staging, 0);
    }
    return n;
}

/* The UINT at `at` of a buffer. */
static UINT word(ID3D11Buffer *b, int at)
{
    D3D11_BOX box = {at * 4, 0, 0, at * 4 + 4, 1, 1};
    ID3D11Buffer *s = buffer(16, D3D11_USAGE_STAGING, 0, 0, 0, NULL);
    D3D11_MAPPED_SUBRESOURCE m;
    UINT v = 0xBAD;
    ID3D11DeviceContext_CopySubresourceRegion(ctx, (ID3D11Resource *)s, 0, 0, 0, 0, (ID3D11Resource *)b, 0, &box);
    if (SUCCEEDED(ID3D11DeviceContext_Map(ctx, (ID3D11Resource *)s, 0, D3D11_MAP_READ, 0, &m))) {
        v = *(UINT *)m.pData;
        ID3D11DeviceContext_Unmap(ctx, (ID3D11Resource *)s, 0);
    }
    ID3D11Buffer_Release(s);
    return v;
}

/* How many pixels of the image's level 1 are level 0's (tagged) plus 1. */
static int level1(ID3D11Texture2D *image, UINT tag)
{
    D3D11_TEXTURE2D_DESC d;
    ID3D11Texture2D *back = NULL;
    D3D11_MAPPED_SUBRESOURCE m;
    int x, y, good = 0;
    ID3D11Texture2D_GetDesc(image, &d);
    d.Usage = D3D11_USAGE_STAGING; d.BindFlags = 0; d.CPUAccessFlags = D3D11_CPU_ACCESS_READ;
    check("image staging", ID3D11Device_CreateTexture2D(dev, &d, NULL, &back));
    ID3D11DeviceContext_CopyResource(ctx, (ID3D11Resource *)back, (ID3D11Resource *)image);
    if (SUCCEEDED(ID3D11DeviceContext_Map(ctx, (ID3D11Resource *)back, 1, D3D11_MAP_READ, 0, &m))) {
        for (y = 0; y < 32; y++)
            for (x = 0; x < 32; x++)
                good += ((UINT *)((BYTE *)m.pData + y * m.RowPitch))[x] == ((UINT)(x * 2) | (UINT)(y * 2) << 8 | tag) + 1;
        ID3D11DeviceContext_Unmap(ctx, (ID3D11Resource *)back, 1);
    }
    ID3D11Texture2D_Release(back);
    return good;
}

int main(int argc, char **argv)
{
    static const float all[12] = {-1, 1, 1, 1, 1, -1, -1, 1, 1, -1, -1, -1};
    static const float half[12] = {-1, 1, 0, 1, 0, -1, -1, 1, 0, -1, -1, -1};
    static const UINT zeros[4] = {0, 0, 0, 0}, filled[4] = {9, 9, 9, 9};
    static const UINT keep = KEEP;
    D3D_FEATURE_LEVEL want = D3D_FEATURE_LEVEL_11_0, got;
    D3D_DRIVER_TYPE driver = D3D_DRIVER_TYPE_HARDWARE;
    D3D11_INPUT_ELEMENT_DESC e = {"POSITION", 0, DXGI_FORMAT_R32G32_FLOAT, 0, 0, D3D11_INPUT_PER_VERTEX_DATA, 0};
    D3D11_TEXTURE2D_DESC td = {64, 64, 1, 1, DXGI_FORMAT_R8G8B8A8_UNORM, {1, 0}, D3D11_USAGE_DEFAULT, D3D11_BIND_RENDER_TARGET, 0, 0};
    ID3D11Buffer *raw, *items, *count;
    ID3D11UnorderedAccessView *raw_uav, *list_uav, *mip_uav[2], *none = NULL, *seen, *seen2;
    ID3D11ShaderResourceView *mip_srv, *no_srv = NULL, *seen_srv;
    ID3D11Texture2D *image;
    ID3D11PixelShader *ps_count, *ps_image, *ps_read, *ps_mip, *ps_append;
    ID3D11ComputeShader *cs, *cs_fill, *cs_mip;
    ID3D11DeviceContext *later;
    ID3D11CommandList *cl = NULL;
    char detail[160];
    HRESULT hr;
    int i;

    setvbuf(stdout, NULL, _IONBF, 0);
    if (argc > 1 && strcmp(argv[1], "warp") == 0) {
        driver = D3D_DRIVER_TYPE_WARP;
    } else {
        char opts[64] = "gpu";
        if (argc > 1) snprintf(opts, sizeof opts, "gpu %s", argv[1]);
        SetEnvironmentVariableA("VEIL_D3D11", opts);
    }
    hr = D3D11CreateDevice(NULL, driver, NULL, 0, &want, 1, D3D11_SDK_VERSION, &dev, &got, &ctx);
    if (FAILED(hr)) {
        printf("dxg3: no device: 0x%lx\ndxg3: FAIL\n", (unsigned long)hr);
        return 1;
    }
    check("target", ID3D11Device_CreateTexture2D(dev, &td, NULL, &target));
    check("target view", ID3D11Device_CreateRenderTargetView(dev, (ID3D11Resource *)target, NULL, &rtv));
    td.Usage = D3D11_USAGE_STAGING; td.BindFlags = 0; td.CPUAccessFlags = D3D11_CPU_ACCESS_READ;
    check("staging", ID3D11Device_CreateTexture2D(dev, &td, NULL, &staging));
    td.Usage = D3D11_USAGE_DEFAULT; td.CPUAccessFlags = 0; td.MipLevels = 2; td.Format = DXGI_FORMAT_R32_UINT;
    td.BindFlags = D3D11_BIND_UNORDERED_ACCESS | D3D11_BIND_SHADER_RESOURCE;
    check("image", ID3D11Device_CreateTexture2D(dev, &td, NULL, &image));
    for (i = 0; i < 2; i++) {
        D3D11_UNORDERED_ACCESS_VIEW_DESC u;
        memset(&u, 0, sizeof u);
        u.Format = DXGI_FORMAT_R32_UINT; u.ViewDimension = D3D11_UAV_DIMENSION_TEXTURE2D; u.Texture2D.MipSlice = i;
        check("image view", ID3D11Device_CreateUnorderedAccessView(dev, (ID3D11Resource *)image, &u, &mip_uav[i]));
    }
    {
        D3D11_SHADER_RESOURCE_VIEW_DESC s;
        memset(&s, 0, sizeof s);
        s.Format = DXGI_FORMAT_R32_UINT; s.ViewDimension = D3D11_SRV_DIMENSION_TEXTURE2D; s.Texture2D.MipLevels = 1;
        check("level 0's view", ID3D11Device_CreateShaderResourceView(dev, (ID3D11Resource *)image, &s, &mip_srv));
    }
    raw = buffer(16, D3D11_USAGE_DEFAULT, D3D11_BIND_UNORDERED_ACCESS, D3D11_RESOURCE_MISC_BUFFER_ALLOW_RAW_VIEWS, 0, zeros);
    items = buffer(16384 * 4, D3D11_USAGE_DEFAULT, D3D11_BIND_UNORDERED_ACCESS, D3D11_RESOURCE_MISC_BUFFER_STRUCTURED, 4, NULL);
    count = buffer(16, D3D11_USAGE_DEFAULT, D3D11_BIND_VERTEX_BUFFER, 0, 0, filled);
    whole = buffer(sizeof all, D3D11_USAGE_DEFAULT, D3D11_BIND_VERTEX_BUFFER, 0, 0, all);
    left = buffer(sizeof half, D3D11_USAGE_DEFAULT, D3D11_BIND_VERTEX_BUFFER, 0, 0, half);
    {
        D3D11_UNORDERED_ACCESS_VIEW_DESC u;
        memset(&u, 0, sizeof u);
        u.Format = DXGI_FORMAT_R32_TYPELESS; u.ViewDimension = D3D11_UAV_DIMENSION_BUFFER;
        u.Buffer.NumElements = 4; u.Buffer.Flags = D3D11_BUFFER_UAV_FLAG_RAW;
        check("raw view", ID3D11Device_CreateUnorderedAccessView(dev, (ID3D11Resource *)raw, &u, &raw_uav));
        u.Format = DXGI_FORMAT_UNKNOWN; u.Buffer.NumElements = 16384; u.Buffer.Flags = D3D11_BUFFER_UAV_FLAG_APPEND;
        check("append view", ID3D11Device_CreateUnorderedAccessView(dev, (ID3D11Resource *)items, &u, &list_uav));
    }
    check("CreateVertexShader", ID3D11Device_CreateVertexShader(dev, vs50_main, sizeof vs50_main, NULL, &vs));
    check("CreateInputLayout", ID3D11Device_CreateInputLayout(dev, &e, 1, vs50_main, sizeof vs50_main, &layout));
    check("CreateComputeShader", ID3D11Device_CreateComputeShader(dev, cs50_append, sizeof cs50_append, NULL, &cs));
    check("CreateComputeShader", ID3D11Device_CreateComputeShader(dev, cs50_fill, sizeof cs50_fill, NULL, &cs_fill));
    check("CreateComputeShader", ID3D11Device_CreateComputeShader(dev, cs50_mip, sizeof cs50_mip, NULL, &cs_mip));
    ps_count = pixel_shader(ps50_count, sizeof ps50_count);
    ps_image = pixel_shader(ps50_image, sizeof ps50_image);
    ps_read = pixel_shader(ps50_read, sizeof ps50_read);
    ps_mip = pixel_shader(ps50_mip, sizeof ps50_mip);
    ps_append = pixel_shader(ps50_append, sizeof ps50_append);
    setup(ctx);

    {
        UINT n;
        int green;
        clear();
        ID3D11DeviceContext_OMSetRenderTargetsAndUnorderedAccessViews(ctx, 1, &rtv, NULL, 1, 1, &raw_uav, &keep);
        quad(ctx, whole, ps_count);
        quad(ctx, left, ps_count);
        n = word(raw, 1);
        green = pixels(0xff00ff00);
        snprintf(detail, sizeof detail, "%u counted (6144), %d drawn (4096), beside it %u (0)", n, green, word(raw, 0));
        result("count", n == 6144 && green == 4096 && word(raw, 0) == 0, detail);
    }
    {
        /* Level 0 written, then read by the draw that writes level 1. */
        int good;
        ID3D11DeviceContext_OMSetRenderTargetsAndUnorderedAccessViews(ctx, 0, NULL, NULL, 1, 1, &mip_uav[0], &keep);
        quad(ctx, whole, ps_image);
        ID3D11DeviceContext_OMSetRenderTargetsAndUnorderedAccessViews(ctx, 0, NULL, NULL, 1, 1, &mip_uav[1], &keep);
        ID3D11DeviceContext_PSSetShaderResources(ctx, 0, 1, &mip_srv);
        viewport(ctx, 32);
        quad(ctx, whole, ps_mip);
        viewport(ctx, 64);
        good = level1(image, 0x50000);
        snprintf(detail, sizeof detail, "%d of level 1's pixels right (1024)", good);
        result("mip", good == 1024, detail);
    }
    {
        int blue;
        clear();
        ID3D11DeviceContext_OMSetRenderTargetsAndUnorderedAccessViews(ctx, 0, NULL, NULL, 1, 1, &mip_uav[0], &keep);
        ID3D11DeviceContext_ClearUnorderedAccessViewUint(ctx, mip_uav[0], zeros);
        quad(ctx, whole, ps_image);
        ID3D11DeviceContext_OMSetRenderTargetsAndUnorderedAccessViews(ctx, 1, &rtv, NULL, 1, 1, &none, &keep);
        ID3D11DeviceContext_PSSetShaderResources(ctx, 0, 1, &mip_srv);
        quad(ctx, whole, ps_read);
        ID3D11DeviceContext_PSSetShaderResources(ctx, 0, 1, &no_srv);
        blue = pixels(0xffff0000);
        snprintf(detail, sizeof detail, "%d pixels read as written (4096)", blue);
        result("image", blue == 4096, detail);
    }
    {
        int good;
        ID3D11DeviceContext_CSSetShader(ctx, cs_fill, NULL, 0);
        ID3D11DeviceContext_CSSetUnorderedAccessViews(ctx, 0, 1, &mip_uav[0], &keep);
        ID3D11DeviceContext_Dispatch(ctx, 8, 8, 1);
        ID3D11DeviceContext_CSSetShader(ctx, cs_mip, NULL, 0);
        ID3D11DeviceContext_CSSetUnorderedAccessViews(ctx, 0, 1, &mip_uav[1], &keep);
        ID3D11DeviceContext_CSSetShaderResources(ctx, 0, 1, &mip_srv);
        ID3D11DeviceContext_Dispatch(ctx, 4, 4, 1);
        ID3D11DeviceContext_CSSetShaderResources(ctx, 0, 1, &no_srv);
        ID3D11DeviceContext_CSSetUnorderedAccessViews(ctx, 0, 1, &none, &keep);
        good = level1(image, 0x70000);
        snprintf(detail, sizeof detail, "%d of level 1's pixels right (1024)", good);
        result("csmip", good == 1024, detail);
    }
    {
        UINT a, b, c, zero = 0, ten = 10;
        ID3D11DeviceContext_OMSetRenderTargetsAndUnorderedAccessViews(ctx, 1, &rtv, NULL, 1, 1, &list_uav, &zero);
        quad(ctx, left, ps_append);
        ID3D11DeviceContext_CopyStructureCount(ctx, count, 4, list_uav);
        a = word(count, 1);
        quad(ctx, whole, ps_append);
        ID3D11DeviceContext_CopyStructureCount(ctx, count, 4, list_uav);
        b = word(count, 1);
        ID3D11DeviceContext_OMSetRenderTargetsAndUnorderedAccessViews(ctx, 1, &rtv, NULL, 1, 1, &list_uav, &ten);
        quad(ctx, left, ps_append);
        ID3D11DeviceContext_CopyStructureCount(ctx, count, 4, list_uav);
        c = word(count, 1);
        snprintf(detail, sizeof detail, "%u, %u, %u (2048, 6144, 2058), beside it %u (9)", a, b, c, word(count, 0));
        result("append", a == 2048 && b == 6144 && c == 2058 && word(count, 0) == 9, detail);
    }
    {
        UINT a, b, c, zero = 0, five = 5;
        ID3D11DeviceContext_OMSetRenderTargetsAndUnorderedAccessViews(ctx, 1, &rtv, NULL, 1, 1, &none, &keep);
        ID3D11DeviceContext_CSSetShader(ctx, cs, NULL, 0);
        ID3D11DeviceContext_CSSetUnorderedAccessViews(ctx, 0, 1, &list_uav, &zero);
        ID3D11DeviceContext_Dispatch(ctx, 1, 1, 1);
        ID3D11DeviceContext_CopyStructureCount(ctx, count, 4, list_uav);
        a = word(count, 1);
        ID3D11DeviceContext_Dispatch(ctx, 2, 1, 1);
        ID3D11DeviceContext_CopyStructureCount(ctx, count, 4, list_uav);
        b = word(count, 1);
        ID3D11DeviceContext_CSSetUnorderedAccessViews(ctx, 0, 1, &list_uav, &five);
        ID3D11DeviceContext_Dispatch(ctx, 1, 1, 1);
        ID3D11DeviceContext_CopyStructureCount(ctx, count, 4, list_uav);
        c = word(count, 1);
        ID3D11DeviceContext_CSSetUnorderedAccessViews(ctx, 0, 1, &none, &keep);
        snprintf(detail, sizeof detail, "%u, %u, %u (64, 192, 69)", a, b, c);
        result("compute", a == 64 && b == 192 && c == 69, detail);
    }
    {
        UINT a, three = 3;
        check("CreateDeferredContext", ID3D11Device_CreateDeferredContext(dev, 0, &later));
        setup(later);
        ID3D11DeviceContext_OMSetRenderTargetsAndUnorderedAccessViews(later, 1, &rtv, NULL, 1, 1, &list_uav, &three);
        quad(later, left, ps_append);
        quad(later, left, ps_append);
        ID3D11DeviceContext_CopyStructureCount(later, count, 8, list_uav);
        check("FinishCommandList", ID3D11DeviceContext_FinishCommandList(later, FALSE, &cl));
        a = word(count, 2);
        ID3D11DeviceContext_ExecuteCommandList(ctx, cl, TRUE);
        snprintf(detail, sizeof detail, "%u before (9), %u after (4099)", a, word(count, 2));
        result("deferred", a == 9 && word(count, 2) == 4099, detail);
        ID3D11CommandList_Release(cl);
        ID3D11DeviceContext_Release(later);
    }
    {
        /* Positions streamed out, 16 bytes a vertex. */
        D3D11_SO_DECLARATION_ENTRY decl = {0, "SV_Position", 0, 0, 4, 0};
        ID3D11GeometryShader *gs = NULL;
        ID3D11Buffer *out = buffer(16 * 24, D3D11_USAGE_DEFAULT, D3D11_BIND_STREAM_OUTPUT, 0, 0, NULL), *no_buffer = NULL;
        UINT stride = 16, start = 0, a, b, c;
        check("stream output", ID3D11Device_CreateGeometryShaderWithStreamOutput(dev, vs50_main, sizeof vs50_main, &decl, 1, &stride, 1, 0, NULL, &gs));
        ID3D11DeviceContext_GSSetShader(ctx, gs, NULL, 0);
        ID3D11DeviceContext_SOSetTargets(ctx, 1, &out, &start);
        quad(ctx, whole, ps_read);
        ID3D11DeviceContext_SOSetTargets(ctx, 1, &out, &start);
        quad(ctx, left, ps_read);
        quad(ctx, whole, ps_read);
        ID3D11DeviceContext_SOSetTargets(ctx, 1, &no_buffer, &start);
        ID3D11DeviceContext_GSSetShader(ctx, NULL, NULL, 0);
        a = word(out, 4); b = word(out, 7 * 4); c = word(out, 7 * 4 + 3);
        snprintf(detail, sizeof detail, "x %08x, then %08x, w %08x (00000000, 3f800000, 3f800000)", a, b, c);
        result("stream", a == 0 && b == 0x3f800000 && c == 0x3f800000, detail);
        ID3D11Buffer_Release(out);
        if (gs) ID3D11GeometryShader_Release(gs);
    }
    {
        /* What each call leaves bound: 1 the view asked after, 0 nothing. */
        int plain, other, kept, srv, late, cs_side;
        ID3D11UnorderedAccessView *two[2];
        ID3D11DeviceContext_OMSetRenderTargetsAndUnorderedAccessViews(ctx, 1, &rtv, NULL, 1, 1, &raw_uav, &keep);
        ID3D11DeviceContext_OMSetRenderTargets(ctx, 1, &rtv, NULL);
        ID3D11DeviceContext_OMGetRenderTargetsAndUnorderedAccessViews(ctx, 0, NULL, NULL, 1, 1, &seen);
        plain = seen != NULL;
        if (seen) ID3D11UnorderedAccessView_Release(seen);

        ID3D11DeviceContext_OMSetRenderTargetsAndUnorderedAccessViews(ctx, 1, &rtv, NULL, 1, 1, &raw_uav, &keep);
        ID3D11DeviceContext_OMSetRenderTargetsAndUnorderedAccessViews(ctx, 1, &rtv, NULL, 2, 1, &mip_uav[0], &keep);
        ID3D11DeviceContext_OMGetRenderTargetsAndUnorderedAccessViews(ctx, 0, NULL, NULL, 1, 2, two);
        other = (two[0] != NULL) | (two[1] != NULL) << 1;
        for (i = 0; i < 2; i++)
            if (two[i]) ID3D11UnorderedAccessView_Release(two[i]);

        ID3D11DeviceContext_OMSetRenderTargetsAndUnorderedAccessViews(ctx, 1, &rtv, NULL, D3D11_KEEP_UNORDERED_ACCESS_VIEWS, D3D11_KEEP_UNORDERED_ACCESS_VIEWS, NULL, NULL);
        ID3D11DeviceContext_OMGetRenderTargetsAndUnorderedAccessViews(ctx, 0, NULL, NULL, 2, 1, &seen);
        kept = seen != NULL;
        if (seen) ID3D11UnorderedAccessView_Release(seen);

        ID3D11DeviceContext_OMSetRenderTargets(ctx, 1, &rtv, NULL);
        ID3D11DeviceContext_OMSetRenderTargetsAndUnorderedAccessViews(ctx, 1, &rtv, NULL, 1, 1, &none, &keep);
        ID3D11DeviceContext_PSSetShaderResources(ctx, 0, 1, &mip_srv);
        ID3D11DeviceContext_OMSetRenderTargetsAndUnorderedAccessViews(ctx, 1, &rtv, NULL, 1, 1, &mip_uav[0], &keep);
        ID3D11DeviceContext_PSGetShaderResources(ctx, 0, 1, &seen_srv);
        srv = seen_srv != NULL;
        if (seen_srv) ID3D11ShaderResourceView_Release(seen_srv);

        ID3D11DeviceContext_PSSetShaderResources(ctx, 0, 1, &mip_srv);
        ID3D11DeviceContext_PSGetShaderResources(ctx, 0, 1, &seen_srv);
        late = seen_srv != NULL;
        if (seen_srv) ID3D11ShaderResourceView_Release(seen_srv);

        ID3D11DeviceContext_CSSetUnorderedAccessViews(ctx, 0, 1, &mip_uav[0], &keep);
        ID3D11DeviceContext_OMGetRenderTargetsAndUnorderedAccessViews(ctx, 0, NULL, NULL, 1, 1, &seen);
        ID3D11DeviceContext_CSGetUnorderedAccessViews(ctx, 0, 1, &seen2);
        cs_side = (seen != NULL) | (seen2 != NULL) << 1;
        if (seen) ID3D11UnorderedAccessView_Release(seen);
        if (seen2) ID3D11UnorderedAccessView_Release(seen2);
        snprintf(detail, sizeof detail, "targets alone %d, another slot %d, kept %d, read view %d, set after %d, compute %d (0 2 1 0 0 2)", plain, other, kept, srv, late, cs_side);
        result("binding", plain == 0 && other == 2 && kept == 1 && srv == 0 && late == 0 && cs_side == 2, detail);
    }

    ID3D11DeviceContext_ClearState(ctx);
    ID3D11ComputeShader_Release(cs_mip);
    ID3D11ComputeShader_Release(cs_fill);
    ID3D11ComputeShader_Release(cs);
    ID3D11PixelShader_Release(ps_append);
    ID3D11PixelShader_Release(ps_mip);
    ID3D11PixelShader_Release(ps_read);
    ID3D11PixelShader_Release(ps_image);
    ID3D11PixelShader_Release(ps_count);
    ID3D11InputLayout_Release(layout);
    ID3D11VertexShader_Release(vs);
    ID3D11UnorderedAccessView_Release(list_uav);
    ID3D11UnorderedAccessView_Release(raw_uav);
    ID3D11ShaderResourceView_Release(mip_srv);
    ID3D11UnorderedAccessView_Release(mip_uav[1]);
    ID3D11UnorderedAccessView_Release(mip_uav[0]);
    ID3D11Buffer_Release(left);
    ID3D11Buffer_Release(whole);
    ID3D11Buffer_Release(count);
    ID3D11Buffer_Release(items);
    ID3D11Buffer_Release(raw);
    ID3D11Texture2D_Release(image);
    ID3D11Texture2D_Release(staging);
    ID3D11RenderTargetView_Release(rtv);
    ID3D11Texture2D_Release(target);
    ID3D11DeviceContext_Release(ctx);
    ID3D11Device_Release(dev);
    printf("dxg3: %s\n", failures ? "FAIL" : "pass");
    return failures != 0;
}
