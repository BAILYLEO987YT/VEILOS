/* The Direct3D 11 calls dx1.c, dx2.c, dx3.c and dx5.c (win32/tests/w29) make,
 * made through Direct3D 10.1 instead: built with this folder first in the
 * include path, the same tests draw the same scenes with d3d10_1.dll and
 * compare them with the same references, which WARP drew.
 *
 * Direct3D 11's types and constants stay (their values are Direct3D 10's);
 * the device and its context are one ID3D10Device1. */
#ifndef SHIM_D3D11_H
#define SHIM_D3D11_H
#include_next <d3d11.h>
#include <d3d10_1.h>

#define DEV(d) ((ID3D10Device *)(d))
#define DEV1(d) ((ID3D10Device1 *)(d))

static inline HRESULT shim_device(D3D_DRIVER_TYPE driver, const DXGI_SWAP_CHAIN_DESC *sd, IDXGISwapChain **sc,
    ID3D11Device **dev, D3D_FEATURE_LEVEL *got, ID3D11DeviceContext **ctx)
{
    ID3D10Device1 *d = NULL;
    D3D10_DRIVER_TYPE t = driver == D3D_DRIVER_TYPE_WARP ? D3D10_DRIVER_TYPE_WARP : D3D10_DRIVER_TYPE_HARDWARE;
    HRESULT r = sd ? D3D10CreateDeviceAndSwapChain1(NULL, t, NULL, 0, D3D10_FEATURE_LEVEL_10_1, D3D10_1_SDK_VERSION, (DXGI_SWAP_CHAIN_DESC *)sd, sc, &d)
                   : D3D10CreateDevice1(NULL, t, NULL, 0, D3D10_FEATURE_LEVEL_10_1, D3D10_1_SDK_VERSION, &d);
    if (FAILED(r)) return r;
    *got = (D3D_FEATURE_LEVEL)ID3D10Device1_GetFeatureLevel(d);
    *dev = (ID3D11Device *)d;
    *ctx = (ID3D11DeviceContext *)d;
    ID3D10Device1_AddRef(d);
    return r;
}
#define D3D11CreateDevice(ad, drv, sw, fl, lv, n, sdk, dev, got, ctx) shim_device(drv, NULL, NULL, dev, got, ctx)
#define D3D11CreateDeviceAndSwapChain(ad, drv, sw, fl, lv, n, sdk, sd, sc, dev, got, ctx) shim_device(drv, sd, sc, dev, got, ctx)
#define IID_ID3D11Texture2D IID_ID3D10Texture2D

/* Making things: the descriptions are the same but where a function is. */
static inline HRESULT shim_buffer(void *d, const D3D11_BUFFER_DESC *b, const void *init, void *out)
{
    D3D10_BUFFER_DESC x = {b->ByteWidth, (D3D10_USAGE)b->Usage, b->BindFlags, b->CPUAccessFlags, b->MiscFlags};
    return ID3D10Device_CreateBuffer(DEV(d), &x, (const D3D10_SUBRESOURCE_DATA *)init, (ID3D10Buffer **)out);
}
static inline HRESULT shim_dsv(void *d, void *r, const D3D11_DEPTH_STENCIL_VIEW_DESC *v, void *out)
{
    D3D10_DEPTH_STENCIL_VIEW_DESC x;
    if (v) {
        x.Format = v->Format;
        x.ViewDimension = (D3D10_DSV_DIMENSION)v->ViewDimension;
        memcpy(&x.Texture2DArray, &v->Texture2DArray, sizeof x.Texture2DArray);
    }
    return ID3D10Device_CreateDepthStencilView(DEV(d), (ID3D10Resource *)r, v ? &x : NULL, (ID3D10DepthStencilView **)out);
}
/* D3D11_SO_NO_RASTERIZED_STREAM isn't in Direct3D 10: shim_no_pixels says
 * that the shader last made was to draw nothing. */
static ID3D10GeometryShader *shim_no_pixels;
static inline HRESULT shim_gs_so(void *d, const void *code, SIZE_T len, const D3D11_SO_DECLARATION_ENTRY *e, UINT n, const UINT *strides, UINT ns, UINT ras, void *out)
{
    D3D10_SO_DECLARATION_ENTRY x[16];
    HRESULT r;
    UINT i;
    for (i = 0; i < n; i++) {
        x[i].SemanticName = e[i].SemanticName; x[i].SemanticIndex = e[i].SemanticIndex; x[i].StartComponent = e[i].StartComponent;
        x[i].ComponentCount = e[i].ComponentCount; x[i].OutputSlot = e[i].OutputSlot;
    }
    (void)ns;
    r = ID3D10Device_CreateGeometryShaderWithStreamOutput(DEV(d), code, len, x, n, strides[0], (ID3D10GeometryShader **)out);
    if (SUCCEEDED(r) && ras == D3D11_SO_NO_RASTERIZED_STREAM) shim_no_pixels = *(ID3D10GeometryShader **)out;
    return r;
}
#undef ID3D11Device_CreateBuffer
#undef ID3D11Device_CreateTexture1D
#undef ID3D11Device_CreateTexture2D
#undef ID3D11Device_CreateTexture3D
#undef ID3D11Device_CreateShaderResourceView
#undef ID3D11Device_CreateRenderTargetView
#undef ID3D11Device_CreateDepthStencilView
#undef ID3D11Device_CreateInputLayout
#undef ID3D11Device_CreateVertexShader
#undef ID3D11Device_CreateGeometryShader
#undef ID3D11Device_CreatePixelShader
#undef ID3D11Device_CreateGeometryShaderWithStreamOutput
#undef ID3D11Device_CreateBlendState
#undef ID3D11Device_CreateDepthStencilState
#undef ID3D11Device_CreateRasterizerState
#undef ID3D11Device_CreateSamplerState
#undef ID3D11Device_CreateQuery
#undef ID3D11Device_CheckFormatSupport
#undef ID3D11Device_CheckMultisampleQualityLevels
#define ID3D11Device_CreateBuffer(d, b, i, o) shim_buffer(d, b, i, o)
#define ID3D11Device_CreateTexture1D(d, t, i, o) ID3D10Device_CreateTexture1D(DEV(d), (const D3D10_TEXTURE1D_DESC *)(t), (const D3D10_SUBRESOURCE_DATA *)(i), (ID3D10Texture1D **)(o))
#define ID3D11Device_CreateTexture2D(d, t, i, o) ID3D10Device_CreateTexture2D(DEV(d), (const D3D10_TEXTURE2D_DESC *)(t), (const D3D10_SUBRESOURCE_DATA *)(i), (ID3D10Texture2D **)(o))
#define ID3D11Device_CreateTexture3D(d, t, i, o) ID3D10Device_CreateTexture3D(DEV(d), (const D3D10_TEXTURE3D_DESC *)(t), (const D3D10_SUBRESOURCE_DATA *)(i), (ID3D10Texture3D **)(o))
#define ID3D11Device_CreateShaderResourceView(d, r, v, o) ID3D10Device1_CreateShaderResourceView1(DEV1(d), (ID3D10Resource *)(r), (const D3D10_SHADER_RESOURCE_VIEW_DESC1 *)(v), (ID3D10ShaderResourceView1 **)(o))
#define ID3D11Device_CreateRenderTargetView(d, r, v, o) ID3D10Device_CreateRenderTargetView(DEV(d), (ID3D10Resource *)(r), (const D3D10_RENDER_TARGET_VIEW_DESC *)(v), (ID3D10RenderTargetView **)(o))
#define ID3D11Device_CreateDepthStencilView(d, r, v, o) shim_dsv(d, r, v, o)
#define ID3D11Device_CreateInputLayout(d, e, n, c, l, o) ID3D10Device_CreateInputLayout(DEV(d), (const D3D10_INPUT_ELEMENT_DESC *)(e), n, c, l, (ID3D10InputLayout **)(o))
#define ID3D11Device_CreateVertexShader(d, c, l, k, o) ID3D10Device_CreateVertexShader(DEV(d), c, l, (ID3D10VertexShader **)(o))
#define ID3D11Device_CreateGeometryShader(d, c, l, k, o) ID3D10Device_CreateGeometryShader(DEV(d), c, l, (ID3D10GeometryShader **)(o))
#define ID3D11Device_CreatePixelShader(d, c, l, k, o) ID3D10Device_CreatePixelShader(DEV(d), c, l, (ID3D10PixelShader **)(o))
#define ID3D11Device_CreateGeometryShaderWithStreamOutput(d, c, l, e, n, s, ns, ras, k, o) shim_gs_so(d, c, l, e, n, s, ns, ras, o)
#define ID3D11Device_CreateBlendState(d, b, o) ID3D10Device1_CreateBlendState1(DEV1(d), (const D3D10_BLEND_DESC1 *)(b), (ID3D10BlendState1 **)(o))
#define ID3D11Device_CreateDepthStencilState(d, s, o) ID3D10Device_CreateDepthStencilState(DEV(d), (const D3D10_DEPTH_STENCIL_DESC *)(s), (ID3D10DepthStencilState **)(o))
#define ID3D11Device_CreateRasterizerState(d, s, o) ID3D10Device_CreateRasterizerState(DEV(d), (const D3D10_RASTERIZER_DESC *)(s), (ID3D10RasterizerState **)(o))
#define ID3D11Device_CreateSamplerState(d, s, o) ID3D10Device_CreateSamplerState(DEV(d), (const D3D10_SAMPLER_DESC *)(s), (ID3D10SamplerState **)(o))
#define ID3D11Device_CreateQuery(d, q, o) ID3D10Device_CreateQuery(DEV(d), (const D3D10_QUERY_DESC *)(q), (ID3D10Query **)(o))
#define ID3D11Device_CheckFormatSupport(d, f, o) ID3D10Device_CheckFormatSupport(DEV(d), f, o)
#define ID3D11Device_CheckMultisampleQualityLevels(d, f, n, o) ID3D10Device_CheckMultisampleQualityLevels(DEV(d), f, n, o)

/* The context's. */
static inline HRESULT shim_map(void *r, UINT sub, D3D11_MAP how, UINT flags, D3D11_MAPPED_SUBRESOURCE *m)
{
    D3D10_RESOURCE_DIMENSION dim;
    HRESULT hr;
    ID3D10Resource_GetType((ID3D10Resource *)r, &dim);
    m->RowPitch = m->DepthPitch = 0;
    switch (dim) {
    case D3D10_RESOURCE_DIMENSION_BUFFER: return ID3D10Buffer_Map((ID3D10Buffer *)r, (D3D10_MAP)how, flags, &m->pData);
    case D3D10_RESOURCE_DIMENSION_TEXTURE1D: return ID3D10Texture1D_Map((ID3D10Texture1D *)r, sub, (D3D10_MAP)how, flags, &m->pData);
    case D3D10_RESOURCE_DIMENSION_TEXTURE2D: {
        D3D10_MAPPED_TEXTURE2D t;
        hr = ID3D10Texture2D_Map((ID3D10Texture2D *)r, sub, (D3D10_MAP)how, flags, &t);
        m->pData = t.pData; m->RowPitch = t.RowPitch;
        return hr;
    }
    default: return ID3D10Texture3D_Map((ID3D10Texture3D *)r, sub, (D3D10_MAP)how, flags, (D3D10_MAPPED_TEXTURE3D *)m);
    }
}
static inline void shim_unmap(void *r, UINT sub)
{
    D3D10_RESOURCE_DIMENSION dim;
    ID3D10Resource_GetType((ID3D10Resource *)r, &dim);
    switch (dim) {
    case D3D10_RESOURCE_DIMENSION_BUFFER: ID3D10Buffer_Unmap((ID3D10Buffer *)r); break;
    case D3D10_RESOURCE_DIMENSION_TEXTURE1D: ID3D10Texture1D_Unmap((ID3D10Texture1D *)r, sub); break;
    case D3D10_RESOURCE_DIMENSION_TEXTURE2D: ID3D10Texture2D_Unmap((ID3D10Texture2D *)r, sub); break;
    default: ID3D10Texture3D_Unmap((ID3D10Texture3D *)r, sub);
    }
}
static inline void shim_viewports(void *d, UINT n, const D3D11_VIEWPORT *v)
{
    D3D10_VIEWPORT x[16];
    UINT i;
    for (i = 0; i < n && i < 16; i++) {
        x[i].TopLeftX = (INT)v[i].TopLeftX; x[i].TopLeftY = (INT)v[i].TopLeftY;
        x[i].Width = (UINT)v[i].Width; x[i].Height = (UINT)v[i].Height;
        x[i].MinDepth = v[i].MinDepth; x[i].MaxDepth = v[i].MaxDepth;
    }
    ID3D10Device_RSSetViewports(DEV(d), n, x);
}
/* Draws with shim_no_pixels bound write no colour and no depth. */
static inline void shim_draw(void *d, UINT n, UINT start)
{
    ID3D10GeometryShader *gs = NULL;
    ID3D10RenderTargetView *rtv = NULL;
    ID3D10DepthStencilView *dsv = NULL;
    ID3D10Device_GSGetShader(DEV(d), &gs);
    if (gs && gs == shim_no_pixels) {
        ID3D10Device_OMGetRenderTargets(DEV(d), 1, &rtv, &dsv);
        ID3D10Device_OMSetRenderTargets(DEV(d), 0, NULL, NULL);
        ID3D10Device_Draw(DEV(d), n, start);
        ID3D10Device_OMSetRenderTargets(DEV(d), 1, &rtv, dsv);
        if (rtv) ID3D10RenderTargetView_Release(rtv);
        if (dsv) ID3D10DepthStencilView_Release(dsv);
    } else {
        ID3D10Device_Draw(DEV(d), n, start);
    }
    if (gs) ID3D10GeometryShader_Release(gs);
}
#undef ID3D11DeviceContext_PSSetShader
#undef ID3D11DeviceContext_VSSetShader
#undef ID3D11DeviceContext_GSSetShader
#undef ID3D11DeviceContext_VSGetShader
#undef ID3D11DeviceContext_Map
#undef ID3D11DeviceContext_Unmap
#undef ID3D11DeviceContext_CopyResource
#undef ID3D11DeviceContext_CopySubresourceRegion
#undef ID3D11DeviceContext_UpdateSubresource
#undef ID3D11DeviceContext_ClearRenderTargetView
#undef ID3D11DeviceContext_ClearDepthStencilView
#undef ID3D11DeviceContext_ClearState
#undef ID3D11DeviceContext_GenerateMips
#undef ID3D11DeviceContext_RSSetState
#undef ID3D11DeviceContext_RSSetViewports
#undef ID3D11DeviceContext_OMSetRenderTargets
#undef ID3D11DeviceContext_OMSetBlendState
#undef ID3D11DeviceContext_OMSetDepthStencilState
#undef ID3D11DeviceContext_IASetVertexBuffers
#undef ID3D11DeviceContext_IASetIndexBuffer
#undef ID3D11DeviceContext_IASetInputLayout
#undef ID3D11DeviceContext_IASetPrimitiveTopology
#undef ID3D11DeviceContext_PSSetShaderResources
#undef ID3D11DeviceContext_PSSetSamplers
#undef ID3D11DeviceContext_PSSetConstantBuffers
#undef ID3D11DeviceContext_VSSetConstantBuffers
#undef ID3D11DeviceContext_Draw
#undef ID3D11DeviceContext_DrawIndexed
#undef ID3D11DeviceContext_DrawInstanced
#undef ID3D11DeviceContext_DrawAuto
#undef ID3D11DeviceContext_SOSetTargets
#undef ID3D11DeviceContext_End
#undef ID3D11DeviceContext_GetData
#define ID3D11DeviceContext_PSSetShader(c, s, ci, n) ID3D10Device_PSSetShader(DEV(c), (ID3D10PixelShader *)(s))
#define ID3D11DeviceContext_VSSetShader(c, s, ci, n) ID3D10Device_VSSetShader(DEV(c), (ID3D10VertexShader *)(s))
#define ID3D11DeviceContext_GSSetShader(c, s, ci, n) ID3D10Device_GSSetShader(DEV(c), (ID3D10GeometryShader *)(s))
#define ID3D11DeviceContext_VSGetShader(c, s, ci, n) (*(n) = 0, ID3D10Device_VSGetShader(DEV(c), (ID3D10VertexShader **)(s)))
#define ID3D11DeviceContext_Map(c, r, s, h, f, m) shim_map(r, s, h, f, m)
#define ID3D11DeviceContext_Unmap(c, r, s) shim_unmap(r, s)
#define ID3D11DeviceContext_CopyResource(c, d, s) ID3D10Device_CopyResource(DEV(c), (ID3D10Resource *)(d), (ID3D10Resource *)(s))
#define ID3D11DeviceContext_CopySubresourceRegion(c, d, ds, x, y, z, s, ss, b) ID3D10Device_CopySubresourceRegion(DEV(c), (ID3D10Resource *)(d), ds, x, y, z, (ID3D10Resource *)(s), ss, (const D3D10_BOX *)(b))
#define ID3D11DeviceContext_UpdateSubresource(c, d, s, b, p, r, z) ID3D10Device_UpdateSubresource(DEV(c), (ID3D10Resource *)(d), s, (const D3D10_BOX *)(b), p, r, z)
#define ID3D11DeviceContext_ClearRenderTargetView(c, v, k) ID3D10Device_ClearRenderTargetView(DEV(c), (ID3D10RenderTargetView *)(v), k)
#define ID3D11DeviceContext_ClearDepthStencilView(c, v, f, d, s) ID3D10Device_ClearDepthStencilView(DEV(c), (ID3D10DepthStencilView *)(v), f, d, s)
#define ID3D11DeviceContext_ClearState(c) ID3D10Device_ClearState(DEV(c))
#define ID3D11DeviceContext_GenerateMips(c, v) ID3D10Device_GenerateMips(DEV(c), (ID3D10ShaderResourceView *)(v))
#define ID3D11DeviceContext_RSSetState(c, s) ID3D10Device_RSSetState(DEV(c), (ID3D10RasterizerState *)(s))
#define ID3D11DeviceContext_RSSetViewports(c, n, v) shim_viewports(c, n, v)
#define ID3D11DeviceContext_OMSetRenderTargets(c, n, r, d) ID3D10Device_OMSetRenderTargets(DEV(c), n, (ID3D10RenderTargetView *const *)(r), (ID3D10DepthStencilView *)(d))
#define ID3D11DeviceContext_OMSetBlendState(c, b, f, m) ID3D10Device_OMSetBlendState(DEV(c), (ID3D10BlendState *)(b), f, m)
#define ID3D11DeviceContext_OMSetDepthStencilState(c, s, r) ID3D10Device_OMSetDepthStencilState(DEV(c), (ID3D10DepthStencilState *)(s), r)
#define ID3D11DeviceContext_IASetVertexBuffers(c, s, n, b, st, o) ID3D10Device_IASetVertexBuffers(DEV(c), s, n, (ID3D10Buffer *const *)(b), st, o)
#define ID3D11DeviceContext_IASetIndexBuffer(c, b, f, o) ID3D10Device_IASetIndexBuffer(DEV(c), (ID3D10Buffer *)(b), f, o)
#define ID3D11DeviceContext_IASetInputLayout(c, l) ID3D10Device_IASetInputLayout(DEV(c), (ID3D10InputLayout *)(l))
#define ID3D11DeviceContext_IASetPrimitiveTopology(c, t) ID3D10Device_IASetPrimitiveTopology(DEV(c), (D3D10_PRIMITIVE_TOPOLOGY)(t))
#define ID3D11DeviceContext_PSSetShaderResources(c, s, n, v) ID3D10Device_PSSetShaderResources(DEV(c), s, n, (ID3D10ShaderResourceView *const *)(v))
#define ID3D11DeviceContext_PSSetSamplers(c, s, n, v) ID3D10Device_PSSetSamplers(DEV(c), s, n, (ID3D10SamplerState *const *)(v))
#define ID3D11DeviceContext_PSSetConstantBuffers(c, s, n, b) ID3D10Device_PSSetConstantBuffers(DEV(c), s, n, (ID3D10Buffer *const *)(b))
#define ID3D11DeviceContext_VSSetConstantBuffers(c, s, n, b) ID3D10Device_VSSetConstantBuffers(DEV(c), s, n, (ID3D10Buffer *const *)(b))
#define ID3D11DeviceContext_Draw(c, n, s) shim_draw(c, n, s)
#define ID3D11DeviceContext_DrawIndexed(c, n, s, b) ID3D10Device_DrawIndexed(DEV(c), n, s, b)
#define ID3D11DeviceContext_DrawInstanced(c, n, i, s, si) ID3D10Device_DrawInstanced(DEV(c), n, i, s, si)
#define ID3D11DeviceContext_DrawAuto(c) ID3D10Device_DrawAuto(DEV(c))
#define ID3D11DeviceContext_SOSetTargets(c, n, b, o) ID3D10Device_SOSetTargets(DEV(c), n, (ID3D10Buffer *const *)(b), o)
#define ID3D11DeviceContext_End(c, q) ID3D10Asynchronous_End((ID3D10Asynchronous *)(q))
#define ID3D11DeviceContext_GetData(c, q, p, n, f) ID3D10Asynchronous_GetData((ID3D10Asynchronous *)(q), p, n, f)

/* The children's own: elsewhere in the vtables. */
#undef ID3D11Asynchronous_GetDataSize
#undef ID3D11BlendState_GetDesc
#undef ID3D11Buffer_GetDesc
#undef ID3D11Texture1D_GetDesc
#undef ID3D11Texture2D_GetDesc
#undef ID3D11Texture3D_GetDesc
static inline void shim_buffer_desc(void *b, D3D11_BUFFER_DESC *o)
{
    D3D10_BUFFER_DESC x;
    ID3D10Buffer_GetDesc((ID3D10Buffer *)b, &x);
    o->ByteWidth = x.ByteWidth; o->Usage = (D3D11_USAGE)x.Usage; o->BindFlags = x.BindFlags;
    o->CPUAccessFlags = x.CPUAccessFlags; o->MiscFlags = x.MiscFlags; o->StructureByteStride = 0;
}
#define ID3D11Asynchronous_GetDataSize(q) ID3D10Asynchronous_GetDataSize((ID3D10Asynchronous *)(q))
#define ID3D11BlendState_GetDesc(b, o) ID3D10BlendState1_GetDesc1((ID3D10BlendState1 *)(b), (D3D10_BLEND_DESC1 *)(o))
#define ID3D11Buffer_GetDesc(b, o) shim_buffer_desc(b, o)
#define ID3D11Texture1D_GetDesc(t, o) ID3D10Texture1D_GetDesc((ID3D10Texture1D *)(t), (D3D10_TEXTURE1D_DESC *)(o))
#define ID3D11Texture2D_GetDesc(t, o) ID3D10Texture2D_GetDesc((ID3D10Texture2D *)(t), (D3D10_TEXTURE2D_DESC *)(o))
#define ID3D11Texture3D_GetDesc(t, o) ID3D10Texture3D_GetDesc((ID3D10Texture3D *)(t), (D3D10_TEXTURE3D_DESC *)(o))
#endif
