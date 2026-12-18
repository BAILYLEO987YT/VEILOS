/*
 * dxq: dx2's panel 2 (a mipmapped texture on a quad in perspective, two
 * triangles) drawn several ways, to find where a GPU's picture differs
 * from WARP's. Writes what it draws as FILE (a PPM, 384x128: panels of
 * 64x64, six a row).
 *
 *   dxq FILE            drawn by WARP
 *   dxq gpu FILE [OPTS] drawn on this machine's GPU (on VEILOS:
 *                       VEIL_D3D11="gpu OPTS")
 *
 * Panels: 0 as dx2 draws it; 1 its triangles the other way round; 2 the
 * quad split along its other diagonal; 3 as one triangle strip; 4 with
 * the nearest mip level (no blending between levels); 5 the level of
 * detail (CalculateLevelOfDetailUnclamped, level 6 white); 6 ddx of the
 * coordinates; 7 ddy; 8 the coordinates' fractions; 9 the level of detail
 * with the triangles the other way round.
 */
#define COBJMACROS
#include <windows.h>
#include <d3d11.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "build/dxq_vs40_main.h"
#include "build/dxq_ps40_tex.h"
#include "build/dxq_ps41_lod.h"
#include "build/dxq_ps40_ddx.h"
#include "build/dxq_ps40_ddy.h"
#include "build/dxq_ps40_uv.h"

#define W 384
#define H 128

typedef struct {
    float x, y, z;
    DWORD c;
    float u, v;
} Vtx;

static ID3D11Device *dev;
static ID3D11DeviceContext *ctx;

#define RGBA(r, g, b, a) ((DWORD)(r) | (DWORD)(g) << 8 | (DWORD)(b) << 16 | (DWORD)(a) << 24)

static void check(const char *what, HRESULT hr)
{
    if (FAILED(hr))
        printf("%s: 0x%lx\n", what, (unsigned long)hr);
}

static void panel(int n)
{
    D3D11_VIEWPORT vp;
    vp.TopLeftX = (float)((n % 6) * 64); vp.TopLeftY = (float)((n / 6) * 64);
    vp.Width = 64; vp.Height = 64; vp.MinDepth = 0; vp.MaxDepth = 1;
    ID3D11DeviceContext_RSSetViewports(ctx, 1, &vp);
}

static void draw(const Vtx *v, int n, D3D11_PRIMITIVE_TOPOLOGY t)
{
    D3D11_BUFFER_DESC d;
    D3D11_SUBRESOURCE_DATA s;
    ID3D11Buffer *vb = NULL;
    UINT stride = sizeof(Vtx), off = 0;
    memset(&d, 0, sizeof d);
    d.ByteWidth = n * sizeof(Vtx); d.Usage = D3D11_USAGE_DEFAULT; d.BindFlags = D3D11_BIND_VERTEX_BUFFER;
    s.pSysMem = v; s.SysMemPitch = s.SysMemSlicePitch = 0;
    check("CreateBuffer", ID3D11Device_CreateBuffer(dev, &d, &s, &vb));
    ID3D11DeviceContext_IASetVertexBuffers(ctx, 0, 1, &vb, &stride, &off);
    ID3D11DeviceContext_IASetPrimitiveTopology(ctx, t);
    ID3D11DeviceContext_Draw(ctx, n, 0);
    ID3D11Buffer_Release(vb);
}

static ID3D11PixelShader *pshader(const void *code, SIZE_T len)
{
    ID3D11PixelShader *p = NULL;
    check("CreatePixelShader", ID3D11Device_CreatePixelShader(dev, code, len, NULL, &p));
    return p;
}

static ID3D11SamplerState *sampler(D3D11_FILTER f)
{
    D3D11_SAMPLER_DESC d;
    ID3D11SamplerState *s = NULL;
    memset(&d, 0, sizeof d);
    d.Filter = f; d.AddressU = d.AddressV = d.AddressW = D3D11_TEXTURE_ADDRESS_WRAP; d.MaxAnisotropy = 1;
    d.ComparisonFunc = D3D11_COMPARISON_NEVER; d.MinLOD = 0; d.MaxLOD = D3D11_FLOAT32_MAX;
    check("CreateSamplerState", ID3D11Device_CreateSamplerState(dev, &d, &s));
    return s;
}

int main(int argc, char **argv)
{
    static unsigned char img[W * H * 3];
    static DWORD px[64 * 64];
    D3D_FEATURE_LEVEL want[2] = {D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_10_0}, got;
    D3D_DRIVER_TYPE driver = D3D_DRIVER_TYPE_WARP;
    D3D11_INPUT_ELEMENT_DESC e[3] = {
        {"POSITION", 0, DXGI_FORMAT_R32G32B32_FLOAT, 0, 0, D3D11_INPUT_PER_VERTEX_DATA, 0},
        {"COLOR", 0, DXGI_FORMAT_R8G8B8A8_UNORM, 0, 12, D3D11_INPUT_PER_VERTEX_DATA, 0},
        {"TEXCOORD", 0, DXGI_FORMAT_R32G32_FLOAT, 0, 16, D3D11_INPUT_PER_VERTEX_DATA, 0},
    };
    /* dx2's panel 2: m gives w = z, so the far edge (z 3) is smaller. */
    float m[16] = {1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0.25f, 1, 0, 0, 0, 0}, xf[16];
    Vtx TL = {-3, 3, 3, 0, 0, 0}, TR = {3, 3, 3, 0, 4, 0}, BR = {1, -1, 1, 0, 4, 8}, BL = {-1, -1, 1, 0, 0, 8};
    Vtx as_dx2[6], swapped[6], other[6], strip[4];
    ID3D11Texture2D *t, *back, *st;
    ID3D11RenderTargetView *rtv;
    ID3D11ShaderResourceView *v;
    ID3D11Buffer *cb;
    ID3D11InputLayout *layout;
    ID3D11VertexShader *vs;
    ID3D11PixelShader *ps_tex, *ps_lod, *ps_ddx, *ps_ddy, *ps_uv;
    ID3D11SamplerState *lin, *mip_point;
    D3D11_TEXTURE2D_DESC td;
    D3D11_BUFFER_DESC bd;
    D3D11_SUBRESOURCE_DATA sd;
    D3D11_MAPPED_SUBRESOURCE mp;
    const char *out;
    float black[4] = {0, 0, 0, 1};
    HRESULT hr;
    int i, j, l, x, y;
    FILE *fo;

    setvbuf(stdout, NULL, _IONBF, 0);
    if (argc > 2 && strcmp(argv[1], "gpu") == 0) {
        char opts[64] = "gpu";
        if (argc > 3) snprintf(opts, sizeof opts, "gpu %s", argv[3]);
        SetEnvironmentVariableA("VEIL_D3D11", opts);
        driver = D3D_DRIVER_TYPE_HARDWARE;
        out = argv[2];
    } else if (argc > 1) {
        out = argv[1];
    } else {
        printf("usage: dxq FILE | dxq gpu FILE [OPTS]\n");
        return 1;
    }
    hr = D3D11CreateDevice(NULL, driver, NULL, 0, want, 2, D3D11_SDK_VERSION, &dev, &got, &ctx);
    printf("device: %s, feature level 0x%x\n", SUCCEEDED(hr) ? "created" : "FAILED", (int)got);
    if (FAILED(hr))
        return 1;

    memset(&td, 0, sizeof td);
    td.Width = W; td.Height = H; td.MipLevels = 1; td.ArraySize = 1; td.Format = DXGI_FORMAT_R8G8B8A8_UNORM;
    td.SampleDesc.Count = 1; td.Usage = D3D11_USAGE_DEFAULT; td.BindFlags = D3D11_BIND_RENDER_TARGET;
    check("CreateTexture2D (target)", ID3D11Device_CreateTexture2D(dev, &td, NULL, &back));
    check("CreateRenderTargetView", ID3D11Device_CreateRenderTargetView(dev, (ID3D11Resource *)back, NULL, &rtv));
    ID3D11DeviceContext_ClearRenderTargetView(ctx, rtv, black);
    ID3D11DeviceContext_OMSetRenderTargets(ctx, 1, &rtv, NULL);

    /* dx2's texture: a checkerboard, each of its 7 levels tinted. */
    td.Width = 64; td.Height = 64; td.MipLevels = 7; td.BindFlags = D3D11_BIND_SHADER_RESOURCE;
    check("CreateTexture2D", ID3D11Device_CreateTexture2D(dev, &td, NULL, &t));
    for (l = 0; l < 7; l++) {
        int s = 64 >> l;
        DWORD tints[7] = {0, 0x00300000, 0x00003000, 0x00000030, 0x00303000, 0x00003030, 0x00300030};
        for (y = 0; y < s; y++)
            for (x = 0; x < s; x++)
                px[y * s + x] = (((x * 8 / s) + (y * 8 / s)) & 1 ? RGBA(230, 220, 200, 255) : RGBA(40, 60, 120, 255)) + tints[l];
        ID3D11DeviceContext_UpdateSubresource(ctx, (ID3D11Resource *)t, l, NULL, px, s * 4, 0);
    }
    check("CreateShaderResourceView", ID3D11Device_CreateShaderResourceView(dev, (ID3D11Resource *)t, NULL, &v));

    for (i = 0; i < 4; i++)
        for (j = 0; j < 4; j++)
            xf[j * 4 + i] = m[i * 4 + j];
    memset(&bd, 0, sizeof bd);
    bd.ByteWidth = sizeof xf; bd.Usage = D3D11_USAGE_DEFAULT; bd.BindFlags = D3D11_BIND_CONSTANT_BUFFER;
    sd.pSysMem = xf; sd.SysMemPitch = sd.SysMemSlicePitch = 0;
    check("CreateBuffer (constants)", ID3D11Device_CreateBuffer(dev, &bd, &sd, &cb));

    check("CreateVertexShader", ID3D11Device_CreateVertexShader(dev, vs40_main, sizeof vs40_main, NULL, &vs));
    check("CreateInputLayout", ID3D11Device_CreateInputLayout(dev, e, 3, vs40_main, sizeof vs40_main, &layout));
    ps_tex = pshader(ps40_tex, sizeof ps40_tex);
    ps_lod = pshader(ps41_lod, sizeof ps41_lod);
    ps_ddx = pshader(ps40_ddx, sizeof ps40_ddx);
    ps_ddy = pshader(ps40_ddy, sizeof ps40_ddy);
    ps_uv = pshader(ps40_uv, sizeof ps40_uv);
    lin = sampler(D3D11_FILTER_MIN_MAG_MIP_LINEAR);
    mip_point = sampler(D3D11_FILTER_MIN_MAG_LINEAR_MIP_POINT);

    ID3D11DeviceContext_IASetInputLayout(ctx, layout);
    ID3D11DeviceContext_VSSetShader(ctx, vs, NULL, 0);
    ID3D11DeviceContext_VSSetConstantBuffers(ctx, 0, 1, &cb);
    ID3D11DeviceContext_PSSetShaderResources(ctx, 0, 1, &v);
    ID3D11DeviceContext_PSSetSamplers(ctx, 0, 1, &lin);

    TL.c = TR.c = BR.c = BL.c = RGBA(255, 255, 255, 255);
    as_dx2[0] = TL; as_dx2[1] = TR; as_dx2[2] = BR; as_dx2[3] = TL; as_dx2[4] = BR; as_dx2[5] = BL;
    for (i = 0; i < 3; i++) {
        swapped[i] = as_dx2[i + 3];
        swapped[i + 3] = as_dx2[i];
    }
    other[0] = TL; other[1] = TR; other[2] = BL; other[3] = TR; other[4] = BR; other[5] = BL;
    strip[0] = TL; strip[1] = TR; strip[2] = BL; strip[3] = BR;

    ID3D11DeviceContext_PSSetShader(ctx, ps_tex, NULL, 0);
    panel(0); draw(as_dx2, 6, D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
    panel(1); draw(swapped, 6, D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
    panel(2); draw(other, 6, D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
    panel(3); draw(strip, 4, D3D11_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
    ID3D11DeviceContext_PSSetSamplers(ctx, 0, 1, &mip_point);
    panel(4); draw(as_dx2, 6, D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
    ID3D11DeviceContext_PSSetSamplers(ctx, 0, 1, &lin);
    ID3D11DeviceContext_PSSetShader(ctx, ps_lod, NULL, 0);
    panel(5); draw(as_dx2, 6, D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
    ID3D11DeviceContext_PSSetShader(ctx, ps_ddx, NULL, 0);
    panel(6); draw(as_dx2, 6, D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
    ID3D11DeviceContext_PSSetShader(ctx, ps_ddy, NULL, 0);
    panel(7); draw(as_dx2, 6, D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
    ID3D11DeviceContext_PSSetShader(ctx, ps_uv, NULL, 0);
    panel(8); draw(as_dx2, 6, D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
    ID3D11DeviceContext_PSSetShader(ctx, ps_lod, NULL, 0);
    panel(9); draw(swapped, 6, D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);

    td.Width = W; td.Height = H; td.MipLevels = 1; td.BindFlags = 0;
    td.Usage = D3D11_USAGE_STAGING; td.CPUAccessFlags = D3D11_CPU_ACCESS_READ;
    check("CreateTexture2D (staging)", ID3D11Device_CreateTexture2D(dev, &td, NULL, &st));
    ID3D11DeviceContext_CopyResource(ctx, (ID3D11Resource *)st, (ID3D11Resource *)back);
    check("Map", ID3D11DeviceContext_Map(ctx, (ID3D11Resource *)st, 0, D3D11_MAP_READ, 0, &mp));
    for (y = 0; y < H; y++)
        for (x = 0; x < W; x++) {
            unsigned char *p = (unsigned char *)mp.pData + y * mp.RowPitch + x * 4, *q = img + (y * W + x) * 3;
            q[0] = p[0]; q[1] = p[1]; q[2] = p[2];
        }
    ID3D11DeviceContext_Unmap(ctx, (ID3D11Resource *)st, 0);
    ID3D11DeviceContext_ClearState(ctx);
    ID3D11DeviceContext_Release(ctx);
    ID3D11Device_Release(dev);

    fo = fopen(out, "wb");
    if (!fo) {
        printf("can't write %s\n", out);
        return 1;
    }
    fprintf(fo, "P6\n%d %d\n255\n", W, H);
    fwrite(img, 1, sizeof img, fo);
    fclose(fo);
    printf("wrote %s\n", out);
    return 0;
}
