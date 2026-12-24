/* fx1.exe: Direct3D 10's effects framework (fx1.fx, fx2.fx, compiled by
 * Microsoft's compiler), state blocks and the helpers d3d10.dll exports.
 *
 * Prints what the interfaces say (to compare with another implementation:
 * build.sh), then draws each pass of the effect twice: with ID3D10Effect,
 * and with Direct3D 11, its shaders, states and constants set by hand. The
 * two must be the same to the last bit. */
#define COBJMACROS
#define INITGUID
#include <windows.h>
#include <d3d10_1.h>
#include <d3d10effect.h>
#include <d3d11.h>
#include <stdio.h>
#include <math.h>

#include "build/fx1.h"
#include "build/fx2_pool.h"
#include "build/fx2_child.h"

#define P(what, e) printf("%s: 0x%lx\n", what, (unsigned long)(e))
#define N 64
static int bad;
static ID3D10Device *dev;
static ID3D11Device *dev11;
static ID3D11DeviceContext *ctx;

static const char *str(const char *s) { return s ? s : "(null)"; }

static void type(ID3D10EffectType *t, int depth)
{
    D3D10_EFFECT_TYPE_DESC d;
    UINT i;
    if (FAILED(t->lpVtbl->GetDesc(t, &d))) { printf("%*sno type\n", depth * 2, ""); return; }
    printf("%*stype %s: class %d, type %d, elements %u, members %u, %ux%u, packed %u, unpacked %u, stride %u\n", depth * 2, "",
        str(d.TypeName), d.Class, d.Type, d.Elements, d.Members, d.Rows, d.Columns, d.PackedSize, d.UnpackedSize, d.Stride);
    if (d.Class == D3D10_SVC_STRUCT)
        for (i = 0; i < d.Members; i++) {
            printf("%*smember %s, semantic %s\n", depth * 2 + 2, "", str(t->lpVtbl->GetMemberName(t, i)), str(t->lpVtbl->GetMemberSemantic(t, i)));
            type(t->lpVtbl->GetMemberTypeByIndex(t, i), depth + 2);
        }
}

static void annotation(ID3D10EffectVariable *a)
{
    D3D10_EFFECT_VARIABLE_DESC d;
    D3D10_EFFECT_TYPE_DESC t;
    LPCSTR s = NULL;
#ifndef COMPARE
    int v[4] = {0};
#endif
    ID3D10EffectType *ty = a->lpVtbl->GetType(a);
    a->lpVtbl->GetDesc(a, &d);
    ty->lpVtbl->GetDesc(ty, &t);
    printf("    annotation %s (flags %u): ", d.Name, d.Flags);
    if (SUCCEEDED(a->lpVtbl->AsString(a)->lpVtbl->GetString(a->lpVtbl->AsString(a), &s))) printf("\"%s\"\n", s);
#ifdef COMPARE /* Wine 9.0's crash here: annotations have no values there */
    else printf("-\n");
#else
    else {
        if (t.Class == D3D10_SVC_VECTOR) a->lpVtbl->AsVector(a)->lpVtbl->GetIntVector(a->lpVtbl->AsVector(a), v);
        else if (t.Type == D3D10_SVT_FLOAT) a->lpVtbl->AsScalar(a)->lpVtbl->GetFloat(a->lpVtbl->AsScalar(a), (float *)v);
        else a->lpVtbl->AsScalar(a)->lpVtbl->GetInt(a->lpVtbl->AsScalar(a), v);
        printf("%x %x %x %x\n", v[0], v[1], v[2], v[3]);
    }
#endif
}

static void variable(ID3D10EffectVariable *v)
{
    D3D10_EFFECT_VARIABLE_DESC d;
    UINT i;
    if (FAILED(v->lpVtbl->GetDesc(v, &d))) { printf("  no variable\n"); return; }
    printf("  %s: semantic %s, flags %u, annotations %u, offset %u, bind point %d\n", str(d.Name), str(d.Semantic), d.Flags, d.Annotations, d.BufferOffset, (int)d.ExplicitBindPoint);
    type(v->lpVtbl->GetType(v), 2);
    for (i = 0; i < d.Annotations; i++) annotation(v->lpVtbl->GetAnnotationByIndex(v, i));
}

static ID3D10EffectVariable *var(ID3D10Effect *fx, const char *n) { return fx->lpVtbl->GetVariableByName(fx, n); }

static void reflect(ID3D10Effect *fx)
{
    D3D10_EFFECT_DESC d;
    ID3D10EffectConstantBuffer *cb;
    UINT i, j, k;
    fx->lpVtbl->GetDesc(fx, &d);
    printf("child %d, buffers %u + %u, variables %u + %u, techniques %u\n", d.IsChildEffect, d.ConstantBuffers, d.SharedConstantBuffers, d.GlobalVariables, d.SharedGlobalVariables, d.Techniques);
    for (i = 0; i < d.ConstantBuffers; i++) {
        cb = fx->lpVtbl->GetConstantBufferByIndex(fx, i);
        printf("buffer %u:\n", i);
        variable((ID3D10EffectVariable *)cb);
    }
    for (i = 0; i < d.GlobalVariables; i++) { printf("variable %u:\n", i); variable(fx->lpVtbl->GetVariableByIndex(fx, i)); }
    for (i = 0; i < d.Techniques; i++) {
        ID3D10EffectTechnique *t = fx->lpVtbl->GetTechniqueByIndex(fx, i);
        D3D10_TECHNIQUE_DESC td;
        t->lpVtbl->GetDesc(t, &td);
        printf("technique %s: passes %u, annotations %u\n", str(td.Name), td.Passes, td.Annotations);
        for (j = 0; j < td.Annotations; j++) annotation(t->lpVtbl->GetAnnotationByIndex(t, j));
        for (j = 0; j < td.Passes; j++) {
            ID3D10EffectPass *p = t->lpVtbl->GetPassByIndex(t, j);
            D3D10_PASS_DESC pd;
            D3D10_PASS_SHADER_DESC sd;
            p->lpVtbl->GetDesc(p, &pd);
            printf("  pass %s: annotations %u, signature %s %u, stencil %u, mask %x, factor %g %g %g %g\n", str(pd.Name), pd.Annotations, pd.pIAInputSignature ? "yes" : "no",
                (UINT)pd.IAInputSignatureSize, pd.StencilRef, pd.SampleMask, pd.BlendFactor[0], pd.BlendFactor[1], pd.BlendFactor[2], pd.BlendFactor[3]);
            for (k = 0; k < pd.Annotations; k++) annotation(p->lpVtbl->GetAnnotationByIndex(p, k));
            for (k = 0; k < 3; k++) {
                D3D10_EFFECT_SHADER_DESC s;
                HRESULT r = k == 0 ? p->lpVtbl->GetVertexShaderDesc(p, &sd) : k == 1 ? p->lpVtbl->GetGeometryShaderDesc(p, &sd) : p->lpVtbl->GetPixelShaderDesc(p, &sd);
                printf("    %s: 0x%lx, valid %d, index %u", k == 0 ? "VS" : k == 1 ? "GS" : "PS", r, sd.pShaderVariable->lpVtbl->IsValid(sd.pShaderVariable), sd.ShaderIndex);
                if (SUCCEEDED(sd.pShaderVariable->lpVtbl->GetShaderDesc(sd.pShaderVariable, sd.ShaderIndex, &s)))
                    printf(", inline %d, %u bytes, in %u, out %u, SO %s", s.IsInline, s.BytecodeLength, s.NumInputSignatureEntries, s.NumOutputSignatureEntries, str(s.SODecl));
                printf("\n");
            }
        }
    }
}

static void values(ID3D10Effect *fx)
{
    ID3D10EffectVariable *v;
    ID3D10EffectScalarVariable *s;
    ID3D10EffectVectorVariable *vec;
    ID3D10EffectMatrixVariable *m;
    float f[16], g[16], raw[32];
    int i, iv[8];
    BOOL b;
    LPCSTR text;
    D3D10_BLEND_DESC bd;
    D3D10_SAMPLER_DESC sd;
    D3D10_RASTERIZER_DESC rd;
    D3D10_DEPTH_STENCIL_DESC dd;

    printf("--- values\n");
    s = var(fx, "gain")->lpVtbl->AsScalar(var(fx, "gain"));
    s->lpVtbl->GetFloat(s, f); s->lpVtbl->GetInt(s, iv); s->lpVtbl->GetBool(s, &b);
    printf("gain: %g, %d, %d\n", f[0], iv[0], b);
    P("SetInt", s->lpVtbl->SetInt(s, 3)); s->lpVtbl->GetFloat(s, f); printf("  %g\n", f[0]);
    P("SetBool", s->lpVtbl->SetBool(s, TRUE)); s->lpVtbl->GetFloat(s, f); printf("  %g\n", f[0]);
    s->lpVtbl->SetFloat(s, 2);
    s = var(fx, "count")->lpVtbl->AsScalar(var(fx, "count"));
    P("count SetFloat 4.75", s->lpVtbl->SetFloat(s, 4.75f)); s->lpVtbl->GetInt(s, iv); printf("  %d\n", iv[0]);
    s = var(fx, "swap")->lpVtbl->AsScalar(var(fx, "swap"));
    s->lpVtbl->SetFloat(s, 0.5f); s->lpVtbl->GetBool(s, &b); s->lpVtbl->GetFloat(s, f); printf("swap from 0.5: %d, %g\n", !!b, f[0]);
    s->lpVtbl->SetBool(s, FALSE); s->lpVtbl->GetInt(s, iv); printf("swap off: %d\n", iv[0]);
    v = var(fx, "lights");
    vec = v->lpVtbl->AsVector(v);
    for (i = 0; i < 12; i++) f[i] = i + 1;
    P("lights SetFloatVectorArray", vec->lpVtbl->SetFloatVectorArray(vec, f, 0, 3));
    memset(g, 0, sizeof g); vec->lpVtbl->GetFloatVectorArray(vec, g, 1, 2);
    printf("  %g %g %g, %g %g %g\n", g[0], g[1], g[2], g[4], g[5], g[6]);
    v->lpVtbl->GetRawValue(v, raw, 0, 44); printf("  raw %g %g %g / %g / %g\n", raw[0], raw[1], raw[2], raw[4], raw[10]);
    vec = v->lpVtbl->GetElement(v, 2)->lpVtbl->AsVector(v->lpVtbl->GetElement(v, 2));
    f[0] = 9; f[1] = 8; f[2] = 7; P("lights[2] SetFloatVector", vec->lpVtbl->SetFloatVector(vec, f));
    variable(v->lpVtbl->GetElement(v, 2));
    v->lpVtbl->GetRawValue(v, raw, 32, 12); printf("  raw %g %g %g\n", raw[0], raw[1], raw[2]);
    v = var(fx, "small"); m = v->lpVtbl->AsMatrix(v);
    for (i = 0; i < 16; i++) f[i] = i + 1;
    P("small SetMatrixArray", m->lpVtbl->SetMatrixArray(m, f, 1, 1));
    v->lpVtbl->GetElement(v, 1)->lpVtbl->GetRawValue(v->lpVtbl->GetElement(v, 1), raw, 0, 28);
    printf("  raw %g %g %g / %g %g %g\n", raw[0], raw[1], raw[2], raw[4], raw[5], raw[6]);
    m->lpVtbl->GetMatrixArray(m, g, 1, 1); printf("  %g %g %g %g / %g %g / %g %g / %g\n", g[0], g[1], g[2], g[3], g[4], g[5], g[8], g[9], g[12]);
    m = var(fx, "view")->lpVtbl->AsMatrix(var(fx, "view"));
    m->lpVtbl->SetMatrixTranspose(m, f); m->lpVtbl->GetMatrix(m, g); printf("view: %g %g %g %g\n", g[0], g[1], g[2], g[3]);
    m->lpVtbl->GetRawValue(m, raw, 0, 16); printf("  raw %g %g\n", raw[0], raw[1]);
    v = var(fx, "nested");
    v = v->lpVtbl->GetElement(v, 1);
    variable(v->lpVtbl->GetMemberByName(v, "b"));
    variable(v->lpVtbl->GetMemberBySemantic(v, "foo"));
    P("parent buffer valid", v->lpVtbl->GetParentConstantBuffer(v)->lpVtbl->IsValid(v->lpVtbl->GetParentConstantBuffer(v)));
    v = var(fx, "note"); v->lpVtbl->AsString(v)->lpVtbl->GetString(v->lpVtbl->AsString(v), &text); printf("note: %s\n", text);

    printf("--- what isn't there\n");
    v = var(fx, "nothing");
    P("valid", v->lpVtbl->IsValid(v));
    P("GetDesc", v->lpVtbl->GetDesc(v, (D3D10_EFFECT_VARIABLE_DESC *)raw));
    P("AsMatrix valid", v->lpVtbl->AsMatrix(v)->lpVtbl->IsValid(v->lpVtbl->AsMatrix(v)));
    P("SetMatrix", v->lpVtbl->AsMatrix(v)->lpVtbl->SetMatrix(v->lpVtbl->AsMatrix(v), f));
    P("a scalar as a texture", var(fx, "gain")->lpVtbl->AsShaderResource(var(fx, "gain"))->lpVtbl->IsValid(var(fx, "gain")->lpVtbl->AsShaderResource(var(fx, "gain"))));
    P("technique", fx->lpVtbl->GetTechniqueByName(fx, "none")->lpVtbl->IsValid(fx->lpVtbl->GetTechniqueByName(fx, "none")));
    P("buffer", fx->lpVtbl->GetConstantBufferByIndex(fx, 99)->lpVtbl->IsValid(fx->lpVtbl->GetConstantBufferByIndex(fx, 99)));
    P("semantic", fx->lpVtbl->GetVariableBySemantic(fx, "DIFFUSE")->lpVtbl->IsValid(fx->lpVtbl->GetVariableBySemantic(fx, "DIFFUSE")));

    printf("--- states\n");
    v = var(fx, "over"); P("over", v->lpVtbl->AsBlend(v)->lpVtbl->GetBackingStore(v->lpVtbl->AsBlend(v), 0, &bd));
    printf("  %d, %d %d, %d %d %d, %d %d %d, %x %x\n", bd.AlphaToCoverageEnable, bd.BlendEnable[0], bd.BlendEnable[1], bd.SrcBlend, bd.DestBlend, bd.BlendOp, bd.SrcBlendAlpha, bd.DestBlendAlpha, bd.BlendOpAlpha, bd.RenderTargetWriteMask[0], bd.RenderTargetWriteMask[1]);
    for (i = 0; i < 3; i++) {
        const char *names[] = {"smooth", "sharp", "plain"};
        v = var(fx, names[i]); P(names[i], v->lpVtbl->AsSampler(v)->lpVtbl->GetBackingStore(v->lpVtbl->AsSampler(v), 0, &sd));
        printf("  %x, %d %d %d, %g, %u, %d, %g %g %g %g, %g %g\n", sd.Filter, sd.AddressU, sd.AddressV, sd.AddressW, sd.MipLODBias, sd.MaxAnisotropy, sd.ComparisonFunc, sd.BorderColor[0], sd.BorderColor[1], sd.BorderColor[2], sd.BorderColor[3], sd.MinLOD, sd.MaxLOD);
    }
    v = var(fx, "solid"); P("solid[1]", v->lpVtbl->AsRasterizer(v)->lpVtbl->GetBackingStore(v->lpVtbl->AsRasterizer(v), 1, &rd));
    printf("  %d %d %d, %d %g %g, %d %d %d %d\n", rd.FillMode, rd.CullMode, rd.FrontCounterClockwise, rd.DepthBias, rd.DepthBiasClamp, rd.SlopeScaledDepthBias, rd.DepthClipEnable, rd.ScissorEnable, rd.MultisampleEnable, rd.AntialiasedLineEnable);
    v = var(fx, "nodepth"); P("nodepth", v->lpVtbl->AsDepthStencil(v)->lpVtbl->GetBackingStore(v->lpVtbl->AsDepthStencil(v), 0, &dd));
    printf("  %d %d %d, %d %x %x, %d %d %d %d, %d %d %d %d\n", dd.DepthEnable, dd.DepthWriteMask, dd.DepthFunc, dd.StencilEnable, dd.StencilReadMask, dd.StencilWriteMask, dd.FrontFace.StencilFailOp, dd.FrontFace.StencilDepthFailOp,
        dd.FrontFace.StencilPassOp, dd.FrontFace.StencilFunc, dd.BackFace.StencilFailOp, dd.BackFace.StencilDepthFailOp, dd.BackFace.StencilPassOp, dd.BackFace.StencilFunc);
}

typedef struct { float p[3]; float c[4]; float t[2]; } Vtx;
/* A quad that leaves a border, and a triangle over part of it. */
static const Vtx verts[9] = {
    {{-0.8f, 0.8f, 0.5f}, {1, 0, 0, 1}, {0, 0}}, {{0.8f, 0.8f, 0.5f}, {0, 1, 0, 0.5f}, {1, 0}}, {{0.8f, -0.8f, 0.5f}, {0, 0, 1, 1}, {1, 1}},
    {{-0.8f, 0.8f, 0.5f}, {1, 0, 0, 1}, {0, 0}}, {{0.8f, -0.8f, 0.5f}, {0, 0, 1, 1}, {1, 1}}, {{-0.8f, -0.8f, 0.5f}, {1, 1, 0, 0.25f}, {0, 1}},
    {{-0.2f, 0.9f, 0.4f}, {1, 1, 1, 0.5f}, {0.3f, 0}}, {{0.9f, -0.3f, 0.4f}, {0.5f, 1, 1, 0.8f}, {1, 0.7f}}, {{-0.9f, -0.6f, 0.4f}, {1, 0.5f, 1, 0.3f}, {0, 0.9f}},
};
static DWORD texels[3][16 * 16];
static const float world[16] = {0.9f, 0.1f, 0, 0, -0.1f, 0.9f, 0, 0, 0, 0, 1, 0, 0.05f, -0.05f, 0, 1};
static const float view[16] = {1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0.1f, 0, 0, 1};
static const float back[4] = {0.2f, 0.3f, 0.4f, 1};

static void set_values(ID3D10Effect *fx, ID3D10ShaderResourceView **t)
{
    ID3D10EffectVariable *v;
    float l[9] = {0, 0, 0, 0.5f, 1, 0.75f, 0, 0, 0}, tint[4] = {1, 0.75f, 0.5f, 0.8f}, m[16] = {0, 0, 0, 0, 0, 0, 0, 0, 0, 0.6f};
    float b[2] = {0, 0.9f};
#define VAR(n, as, call) v = var(fx, n); v->lpVtbl->as(v)->lpVtbl->call
#define ME v
    v = var(fx, "world"); v->lpVtbl->AsMatrix(v)->lpVtbl->SetMatrix(v->lpVtbl->AsMatrix(v), (float *)world);
    v = var(fx, "view"); v->lpVtbl->AsMatrix(v)->lpVtbl->SetMatrix(v->lpVtbl->AsMatrix(v), (float *)view);
    v = var(fx, "tint"); v->lpVtbl->AsVector(v)->lpVtbl->SetFloatVector(v->lpVtbl->AsVector(v), tint);
    v = var(fx, "lights"); v->lpVtbl->AsVector(v)->lpVtbl->SetFloatVectorArray(v->lpVtbl->AsVector(v), l, 0, 3);
    v = var(fx, "swap"); v->lpVtbl->AsScalar(v)->lpVtbl->SetBool(v->lpVtbl->AsScalar(v), TRUE);
    v = var(fx, "count"); v->lpVtbl->AsScalar(v)->lpVtbl->SetInt(v->lpVtbl->AsScalar(v), 7);
    v = var(fx, "gain"); v->lpVtbl->AsScalar(v)->lpVtbl->SetFloat(v->lpVtbl->AsScalar(v), 1.5f);
    v = var(fx, "small"); v->lpVtbl->AsMatrix(v)->lpVtbl->SetMatrixArray(v->lpVtbl->AsMatrix(v), m, 1, 1);
    v = var(fx, "nested"); v = v->lpVtbl->GetElement(v, 1); v = v->lpVtbl->GetMemberByName(v, "b");
    v->lpVtbl->AsVector(v)->lpVtbl->SetFloatVector(v->lpVtbl->AsVector(v), b);
    v = var(fx, "tex"); v->lpVtbl->AsShaderResource(v)->lpVtbl->SetResource(v->lpVtbl->AsShaderResource(v), t[0]);
    v = var(fx, "pair"); v->lpVtbl->AsShaderResource(v)->lpVtbl->SetResourceArray(v->lpVtbl->AsShaderResource(v), t + 1, 0, 2);
}

static DWORD img10[8][N * N], img11[8][N * N];

static ID3D10Texture2D *tex10(UINT w, UINT h, DXGI_FORMAT f, UINT bind, D3D10_USAGE u, const void *data)
{
    D3D10_TEXTURE2D_DESC d = {w, h, 1, 1, f, {1, 0}, u, bind, u == D3D10_USAGE_STAGING ? D3D10_CPU_ACCESS_READ : 0, 0};
    D3D10_SUBRESOURCE_DATA s = {data, w * 4, 0};
    ID3D10Texture2D *t = NULL;
    if (FAILED(ID3D10Device_CreateTexture2D(dev, &d, data ? &s : NULL, &t))) { printf("CreateTexture2D failed\n"); bad++; }
    return t;
}

static void draw10(ID3D10Effect *fx, UINT passes)
{
    ID3D10Texture2D *rt = tex10(N, N, DXGI_FORMAT_R8G8B8A8_UNORM, D3D10_BIND_RENDER_TARGET, D3D10_USAGE_DEFAULT, NULL);
    ID3D10Texture2D *ds = tex10(N, N, DXGI_FORMAT_D24_UNORM_S8_UINT, D3D10_BIND_DEPTH_STENCIL, D3D10_USAGE_DEFAULT, NULL);
    ID3D10Texture2D *st = tex10(N, N, DXGI_FORMAT_R8G8B8A8_UNORM, 0, D3D10_USAGE_STAGING, NULL), *tx[3];
    ID3D10ShaderResourceView *srv[3];
    ID3D10RenderTargetView *rtv;
    ID3D10DepthStencilView *dsv;
    ID3D10Buffer *vb;
    ID3D10InputLayout *il = NULL;
    ID3D10EffectTechnique *t = fx->lpVtbl->GetTechniqueByName(fx, "Main");
    ID3D10EffectPass *p = t->lpVtbl->GetPassByIndex(t, 0);
    D3D10_PASS_DESC pd;
    D3D10_BUFFER_DESC bd = {sizeof verts, D3D10_USAGE_DEFAULT, D3D10_BIND_VERTEX_BUFFER, 0, 0};
    D3D10_SUBRESOURCE_DATA init = {verts, 0, 0};
    D3D10_VIEWPORT vp = {0, 0, N, N, 0, 1};
    D3D10_MAPPED_TEXTURE2D m;
    D3D10_INPUT_ELEMENT_DESC e[3] = {
        {"POSITION", 0, DXGI_FORMAT_R32G32B32_FLOAT, 0, 0, D3D10_INPUT_PER_VERTEX_DATA, 0},
        {"COLOR", 0, DXGI_FORMAT_R32G32B32A32_FLOAT, 0, 12, D3D10_INPUT_PER_VERTEX_DATA, 0},
        {"TEXCOORD", 0, DXGI_FORMAT_R32G32_FLOAT, 0, 28, D3D10_INPUT_PER_VERTEX_DATA, 0},
    };
    UINT stride = sizeof(Vtx), off = 0, i, y;
    for (i = 0; i < 3; i++) {
        tx[i] = tex10(16, 16, DXGI_FORMAT_R8G8B8A8_UNORM, D3D10_BIND_SHADER_RESOURCE, D3D10_USAGE_DEFAULT, texels[i]);
        ID3D10Device_CreateShaderResourceView(dev, (ID3D10Resource *)tx[i], NULL, &srv[i]);
    }
    ID3D10Device_CreateRenderTargetView(dev, (ID3D10Resource *)rt, NULL, &rtv);
    ID3D10Device_CreateDepthStencilView(dev, (ID3D10Resource *)ds, NULL, &dsv);
    ID3D10Device_CreateBuffer(dev, &bd, &init, &vb);
    p->lpVtbl->GetDesc(p, &pd);
    P("CreateInputLayout from the pass", ID3D10Device_CreateInputLayout(dev, e, 3, pd.pIAInputSignature, pd.IAInputSignatureSize, &il));
    set_values(fx, srv);
    ID3D10Device_IASetInputLayout(dev, il);
    ID3D10Device_IASetVertexBuffers(dev, 0, 1, &vb, &stride, &off);
    ID3D10Device_IASetPrimitiveTopology(dev, D3D10_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
    ID3D10Device_RSSetViewports(dev, 1, &vp);
    ID3D10Device_OMSetRenderTargets(dev, 1, &rtv, dsv);
    p->lpVtbl->Apply(p, 0); /* its states stay for the passes that set none */
    for (i = 0; i < passes; i++) {
        HRESULT r;
        ID3D10Device_ClearRenderTargetView(dev, rtv, back);
        if (i < 7) ID3D10Device_ClearDepthStencilView(dev, dsv, D3D10_CLEAR_DEPTH | D3D10_CLEAR_STENCIL, 1, 0);
        p = t->lpVtbl->GetPassByIndex(t, i);
        if (FAILED(r = p->lpVtbl->Apply(p, 0))) { P("Apply", r); bad++; }
        ID3D10Device_Draw(dev, 9, 0);
        ID3D10Device_CopyResource(dev, (ID3D10Resource *)st, (ID3D10Resource *)rt);
        if (FAILED(ID3D10Texture2D_Map(st, 0, D3D10_MAP_READ, 0, &m))) { printf("Map failed\n"); bad++; continue; }
        for (y = 0; y < N; y++) memcpy(img10[i] + y * N, (char *)m.pData + y * m.RowPitch, N * 4);
        ID3D10Texture2D_Unmap(st, 0);
    }
    {   /* SetResource(NULL) lets them go. */
        ID3D10ShaderResourceView *none[3] = {NULL};
        set_values(fx, none);
    }
    ID3D10Device_ClearState(dev);
    for (i = 0; i < 3; i++) { ID3D10ShaderResourceView_Release(srv[i]); ID3D10Texture2D_Release(tx[i]); }
    ID3D10RenderTargetView_Release(rtv); ID3D10DepthStencilView_Release(dsv); ID3D10Buffer_Release(vb); ID3D10InputLayout_Release(il);
    ID3D10Texture2D_Release(rt); ID3D10Texture2D_Release(ds); ID3D10Texture2D_Release(st);
}

static void code(ID3D10EffectPass *p, int stage, D3D10_EFFECT_SHADER_DESC *s)
{
    D3D10_PASS_SHADER_DESC sd;
    memset(s, 0, sizeof *s);
    if (stage == 0) p->lpVtbl->GetVertexShaderDesc(p, &sd); else if (stage == 1) p->lpVtbl->GetGeometryShaderDesc(p, &sd); else p->lpVtbl->GetPixelShaderDesc(p, &sd);
    sd.pShaderVariable->lpVtbl->GetShaderDesc(sd.pShaderVariable, sd.ShaderIndex, s);
}

static ID3D11Texture2D *tex11(UINT w, UINT h, DXGI_FORMAT f, UINT bind, D3D11_USAGE u, const void *data)
{
    D3D11_TEXTURE2D_DESC d = {w, h, 1, 1, f, {1, 0}, u, bind, u == D3D11_USAGE_STAGING ? D3D11_CPU_ACCESS_READ : 0, 0};
    D3D11_SUBRESOURCE_DATA s = {data, w * 4, 0};
    ID3D11Texture2D *t = NULL;
    ID3D11Device_CreateTexture2D(dev11, &d, data ? &s : NULL, &t);
    return t;
}

/* The same passes, by hand. */
static void draw11(ID3D10Effect *fx, UINT passes)
{
    ID3D11Texture2D *rt = tex11(N, N, DXGI_FORMAT_R8G8B8A8_UNORM, D3D11_BIND_RENDER_TARGET, D3D11_USAGE_DEFAULT, NULL);
    ID3D11Texture2D *ds = tex11(N, N, DXGI_FORMAT_D24_UNORM_S8_UINT, D3D11_BIND_DEPTH_STENCIL, D3D11_USAGE_DEFAULT, NULL);
    ID3D11Texture2D *st = tex11(N, N, DXGI_FORMAT_R8G8B8A8_UNORM, 0, D3D11_USAGE_STAGING, NULL);
    ID3D11ShaderResourceView *srv[3];
    ID3D11RenderTargetView *rtv;
    ID3D11DepthStencilView *dsv;
    ID3D11Buffer *vb, *cb[2];
    ID3D11InputLayout *il = NULL;
    ID3D11SamplerState *smooth, *sharp;
    ID3D11BlendState *off, *over;
    ID3D11DepthStencilState *dss[3];
    ID3D11RasterizerState *solid;
    ID3D10EffectTechnique *t = fx->lpVtbl->GetTechniqueByName(fx, "Main");
    D3D11_BUFFER_DESC bd = {sizeof verts, D3D11_USAGE_DEFAULT, D3D11_BIND_VERTEX_BUFFER, 0, 0, 0};
    D3D11_SUBRESOURCE_DATA init = {verts, 0, 0};
    D3D11_VIEWPORT vp = {0, 0, N, N, 0, 1};
    D3D11_MAPPED_SUBRESOURCE m;
    D3D11_SAMPLER_DESC sd = {D3D11_FILTER_MIN_MAG_MIP_LINEAR, D3D11_TEXTURE_ADDRESS_WRAP, D3D11_TEXTURE_ADDRESS_MIRROR, D3D11_TEXTURE_ADDRESS_CLAMP, 0, 1, D3D11_COMPARISON_NEVER, {0}, -3e38f, 3e38f};
    D3D11_BLEND_DESC bl;
    D3D11_DEPTH_STENCIL_DESC dd;
    D3D11_RASTERIZER_DESC rd = {D3D11_FILL_SOLID, D3D11_CULL_NONE, FALSE, 0, 0, 0, TRUE, FALSE, FALSE, FALSE};
    D3D11_INPUT_ELEMENT_DESC e[3] = {
        {"POSITION", 0, DXGI_FORMAT_R32G32B32_FLOAT, 0, 0, D3D11_INPUT_PER_VERTEX_DATA, 0},
        {"COLOR", 0, DXGI_FORMAT_R32G32B32A32_FLOAT, 0, 12, D3D11_INPUT_PER_VERTEX_DATA, 0},
        {"TEXCOORD", 0, DXGI_FORMAT_R32G32_FLOAT, 0, 28, D3D11_INPUT_PER_VERTEX_DATA, 0},
    };
    float c[76] = {0}, gain[4] = {1.5f}, tint[4] = {1, 0.75f, 0.5f, 0.8f}, factor[4] = {0};
    int i, j, on = -1, seven = 7;
    UINT stride = sizeof(Vtx), zero = 0, y;

    /* PerObject, as HLSL lays it out: world by columns, view by rows. */
    for (i = 0; i < 4; i++) for (j = 0; j < 4; j++) c[j * 4 + i] = world[i * 4 + j];
    memcpy(c + 16, view, 64); memcpy(c + 32, tint, 16);
    c[40] = 0.5f; c[41] = 1; c[42] = 0.75f;   /* lights[1] */
    memcpy(c + 47, &on, 4); memcpy(c + 48, &seven, 4);
    c[52 + 8 + 4 + 2] = 0.6f;                  /* small[1]._32, a column a register */
    c[68 + 4 + 2] = 0.9f;                      /* nested[1].b.y */
    for (i = 0; i < 3; i++) {
        ID3D11Texture2D *x = tex11(16, 16, DXGI_FORMAT_R8G8B8A8_UNORM, D3D11_BIND_SHADER_RESOURCE, D3D11_USAGE_DEFAULT, texels[i]);
        ID3D11Device_CreateShaderResourceView(dev11, (ID3D11Resource *)x, NULL, &srv[i]);
        ID3D11Texture2D_Release(x);
    }
    ID3D11Device_CreateRenderTargetView(dev11, (ID3D11Resource *)rt, NULL, &rtv);
    ID3D11Device_CreateDepthStencilView(dev11, (ID3D11Resource *)ds, NULL, &dsv);
    ID3D11Device_CreateBuffer(dev11, &bd, &init, &vb);
    bd.BindFlags = D3D11_BIND_CONSTANT_BUFFER; bd.ByteWidth = sizeof c; init.pSysMem = c;
    ID3D11Device_CreateBuffer(dev11, &bd, &init, &cb[0]);
    bd.ByteWidth = sizeof gain; init.pSysMem = gain;
    ID3D11Device_CreateBuffer(dev11, &bd, &init, &cb[1]);
    ID3D11Device_CreateSamplerState(dev11, &sd, &smooth);
    sd.Filter = D3D11_FILTER_MIN_MAG_MIP_POINT; sd.AddressU = D3D11_TEXTURE_ADDRESS_BORDER; sd.AddressV = D3D11_TEXTURE_ADDRESS_WRAP;
    sd.BorderColor[0] = 1; sd.BorderColor[2] = 0.5f; sd.BorderColor[3] = 1;
    ID3D11Device_CreateSamplerState(dev11, &sd, &sharp);
    memset(&bl, 0, sizeof bl);
    bl.RenderTarget[0].SrcBlend = bl.RenderTarget[0].SrcBlendAlpha = D3D11_BLEND_ONE;
    bl.RenderTarget[0].DestBlend = bl.RenderTarget[0].DestBlendAlpha = D3D11_BLEND_ZERO;
    bl.RenderTarget[0].BlendOp = bl.RenderTarget[0].BlendOpAlpha = D3D11_BLEND_OP_ADD;
    bl.RenderTarget[0].RenderTargetWriteMask = 15;
    ID3D11Device_CreateBlendState(dev11, &bl, &off);
    bl.RenderTarget[0].BlendEnable = TRUE; bl.RenderTarget[0].SrcBlend = D3D11_BLEND_SRC_ALPHA; bl.RenderTarget[0].DestBlend = D3D11_BLEND_INV_SRC_ALPHA;
    bl.RenderTarget[0].SrcBlendAlpha = D3D11_BLEND_SRC_ALPHA; bl.RenderTarget[0].DestBlendAlpha = D3D11_BLEND_INV_SRC_ALPHA; /* the effects' default */
    ID3D11Device_CreateBlendState(dev11, &bl, &over);
    memset(&dd, 0, sizeof dd);
    dd.DepthWriteMask = D3D11_DEPTH_WRITE_MASK_ALL; dd.DepthFunc = D3D11_COMPARISON_LESS; dd.StencilReadMask = dd.StencilWriteMask = 255;
    dd.FrontFace.StencilFailOp = dd.FrontFace.StencilDepthFailOp = dd.FrontFace.StencilPassOp = D3D11_STENCIL_OP_KEEP; dd.FrontFace.StencilFunc = D3D11_COMPARISON_ALWAYS;
    dd.BackFace = dd.FrontFace;
    ID3D11Device_CreateDepthStencilState(dev11, &dd, &dss[0]);
    dd.StencilEnable = TRUE; dd.FrontFace.StencilPassOp = D3D11_STENCIL_OP_REPLACE;
    ID3D11Device_CreateDepthStencilState(dev11, &dd, &dss[1]);
    dd.FrontFace.StencilPassOp = D3D11_STENCIL_OP_KEEP; dd.FrontFace.StencilFunc = D3D11_COMPARISON_EQUAL;
    ID3D11Device_CreateDepthStencilState(dev11, &dd, &dss[2]);
    ID3D11Device_CreateRasterizerState(dev11, &rd, &solid);

    ID3D11DeviceContext_IASetVertexBuffers(ctx, 0, 1, &vb, &stride, &zero);
    ID3D11DeviceContext_IASetPrimitiveTopology(ctx, D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
    ID3D11DeviceContext_RSSetViewports(ctx, 1, &vp);
    ID3D11DeviceContext_RSSetState(ctx, solid);
    ID3D11DeviceContext_OMSetRenderTargets(ctx, 1, &rtv, dsv);
    ID3D11DeviceContext_VSSetConstantBuffers(ctx, 2, 1, &cb[0]);
    ID3D11DeviceContext_PSSetConstantBuffers(ctx, 2, 1, &cb[0]);
    ID3D11DeviceContext_PSSetConstantBuffers(ctx, 0, 1, &cb[1]);
    for (i = 0; i < (int)passes; i++) {
        ID3D10EffectPass *p = t->lpVtbl->GetPassByIndex(t, i);
        D3D10_EFFECT_SHADER_DESC s[3];
        ID3D11VertexShader *vs = NULL;
        ID3D11GeometryShader *gs = NULL;
        ID3D11PixelShader *ps = NULL;
        for (j = 0; j < 3; j++) code(p, j, &s[j]);
        ID3D11Device_CreateVertexShader(dev11, s[0].pBytecode, s[0].BytecodeLength, NULL, &vs);
        if (s[1].BytecodeLength) ID3D11Device_CreateGeometryShader(dev11, s[1].pBytecode, s[1].BytecodeLength, NULL, &gs);
        ID3D11Device_CreatePixelShader(dev11, s[2].pBytecode, s[2].BytecodeLength, NULL, &ps);
        if (!il) { ID3D11Device_CreateInputLayout(dev11, e, 3, s[0].pBytecode, s[0].BytecodeLength, &il); ID3D11DeviceContext_IASetInputLayout(ctx, il); }
        ID3D11DeviceContext_VSSetShader(ctx, vs, NULL, 0); ID3D11DeviceContext_GSSetShader(ctx, gs, NULL, 0); ID3D11DeviceContext_PSSetShader(ctx, ps, NULL, 0);
        /* Colour, Texture, Two, Blend, Vars, Shrink, Mark, Marked. */
        ID3D11DeviceContext_PSSetShaderResources(ctx, 0, 2, i == 2 ? srv + 1 : srv);
        ID3D11DeviceContext_PSSetSamplers(ctx, 0, 1, i == 2 ? &sharp : &smooth);
        ID3D11DeviceContext_OMSetBlendState(ctx, i == 3 ? over : off, factor, 0xffffffff);
        ID3D11DeviceContext_OMSetDepthStencilState(ctx, dss[i < 6 ? 0 : i - 5], i < 6 ? 0 : 5);
        ID3D11DeviceContext_ClearRenderTargetView(ctx, rtv, back);
        if (i < 7) ID3D11DeviceContext_ClearDepthStencilView(ctx, dsv, D3D11_CLEAR_DEPTH | D3D11_CLEAR_STENCIL, 1, 0);
        ID3D11DeviceContext_Draw(ctx, 9, 0);
        ID3D11DeviceContext_CopyResource(ctx, (ID3D11Resource *)st, (ID3D11Resource *)rt);
        ID3D11DeviceContext_Map(ctx, (ID3D11Resource *)st, 0, D3D11_MAP_READ, 0, &m);
        for (y = 0; y < N; y++) memcpy(img11[i] + y * N, (char *)m.pData + y * m.RowPitch, N * 4);
        ID3D11DeviceContext_Unmap(ctx, (ID3D11Resource *)st, 0);
        if (vs) ID3D11VertexShader_Release(vs);
        if (gs) ID3D11GeometryShader_Release(gs);
        if (ps) ID3D11PixelShader_Release(ps);
    }
    ID3D11DeviceContext_ClearState(ctx);
}

/* The last technique: vertices streamed out, into the effect's targets. */
static void stream(ID3D10Effect *fx)
{
    ID3D10EffectTechnique *t = fx->lpVtbl->GetTechniqueByName(fx, "Other");
    ID3D10EffectPass *p = t->lpVtbl->GetPassByIndex(t, 0);
    D3D10_BUFFER_DESC bd = {sizeof verts, D3D10_USAGE_DEFAULT, D3D10_BIND_VERTEX_BUFFER, 0, 0}, so = {256, D3D10_USAGE_DEFAULT, D3D10_BIND_STREAM_OUTPUT, 0, 0}, st = {256, D3D10_USAGE_STAGING, 0, D3D10_CPU_ACCESS_READ, 0};
    D3D10_SUBRESOURCE_DATA init = {verts, 0, 0};
    ID3D10Buffer *vb, *b, *r;
    ID3D10InputLayout *il;
    D3D10_PASS_DESC pd;
    D3D10_INPUT_ELEMENT_DESC e[3] = {
        {"POSITION", 0, DXGI_FORMAT_R32G32B32_FLOAT, 0, 0, D3D10_INPUT_PER_VERTEX_DATA, 0},
        {"COLOR", 0, DXGI_FORMAT_R32G32B32A32_FLOAT, 0, 12, D3D10_INPUT_PER_VERTEX_DATA, 0},
        {"TEXCOORD", 0, DXGI_FORMAT_R32G32_FLOAT, 0, 28, D3D10_INPUT_PER_VERTEX_DATA, 0},
    };
    ID3D10EffectVariable *v;
    UINT stride = sizeof(Vtx), zero = 0, i;
    float *f;
    ID3D10Device_CreateBuffer(dev, &bd, &init, &vb); ID3D10Device_CreateBuffer(dev, &so, NULL, &b); ID3D10Device_CreateBuffer(dev, &st, NULL, &r);
    p->lpVtbl->GetDesc(p, &pd);
    ID3D10Device_CreateInputLayout(dev, e, 3, pd.pIAInputSignature, pd.IAInputSignatureSize, &il);
    ID3D10Device_IASetInputLayout(dev, il);
    ID3D10Device_IASetVertexBuffers(dev, 0, 1, &vb, &stride, &zero);
    ID3D10Device_IASetPrimitiveTopology(dev, D3D10_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
    v = var(fx, "world"); v->lpVtbl->AsMatrix(v)->lpVtbl->SetMatrix(v->lpVtbl->AsMatrix(v), (float *)world);
    v = var(fx, "view"); v->lpVtbl->AsMatrix(v)->lpVtbl->SetMatrix(v->lpVtbl->AsMatrix(v), (float *)view);
    P("Apply (stream output)", p->lpVtbl->Apply(p, 0));
    ID3D10Device_SOSetTargets(dev, 1, &b, &zero);
    ID3D10Device_Draw(dev, 3, 0);
    ID3D10Device_SOSetTargets(dev, 0, NULL, NULL);
    ID3D10Device_CopyResource(dev, (ID3D10Resource *)r, (ID3D10Resource *)b);
    if (SUCCEEDED(ID3D10Buffer_Map(r, D3D10_MAP_READ, 0, (void **)&f))) {
        for (i = 0; i < 3; i++, f += 8) {
            /* view only moves right by 0.1 */
            const float *q = verts[i].p, x = q[0] * world[0] + q[1] * world[4] + world[12] + 0.1f, y = q[0] * world[1] + q[1] * world[5] + world[13];
            int ok = fabs(f[0] - x) < 1e-5 && fabs(f[1] - y) < 1e-5 && f[2] == 0.5f && f[3] == 1;
            printf("  %.3f %.3f %.3f %.3f | %g %g | %g %g%s\n", f[0], f[1], f[2], f[3], f[4], f[5], f[6], f[7], ok ? "" : " WRONG");
            bad += !ok;
        }
        ID3D10Buffer_Unmap(r);
    }
    ID3D10Device_ClearState(dev);
    ID3D10Buffer_Release(vb); ID3D10Buffer_Release(b); ID3D10Buffer_Release(r); ID3D10InputLayout_Release(il);
}

static void pool(void)
{
    ID3D10EffectPool *p = NULL;
    ID3D10Effect *a = NULL, *b = NULL, *pe;
    ID3D10EffectVectorVariable *v;
    ID3D10EffectVariable *x;
    D3D10_EFFECT_VARIABLE_DESC d;
    float red[4] = {0.25f, 0.5f, 0.75f, 1}, got[4] = {0};
    printf("--- a pool\n");
    P("child without its pool", D3D10CreateEffectFromMemory((void *)fx2_child, sizeof fx2_child, 0, dev, NULL, &a));
    P("D3D10CreateEffectPoolFromMemory", D3D10CreateEffectPoolFromMemory((void *)fx2_pool, sizeof fx2_pool, 0, dev, &p));
    if (!p) { bad++; return; }
    pe = p->lpVtbl->AsEffect(p);
    printf("IsPool: %d\n", pe->lpVtbl->IsPool(pe));
    P("child 1", D3D10CreateEffectFromMemory((void *)fx2_child, sizeof fx2_child, D3D10_EFFECT_COMPILE_CHILD_EFFECT, dev, p, &a));
    P("child 2", D3D10CreateEffectFromMemory((void *)fx2_child, sizeof fx2_child, D3D10_EFFECT_COMPILE_CHILD_EFFECT, dev, p, &b));
    if (!a || !b) { bad++; return; }
    x = var(a, "colour"); v = x->lpVtbl->AsVector(x);
    P("set in one", v->lpVtbl->SetFloatVector(v, red));
    x->lpVtbl->GetDesc(x, &d); printf("pooled: %u\n", d.Flags & D3D10_EFFECT_VARIABLE_POOLED);
    x = var(b, "colour"); v = x->lpVtbl->AsVector(x);
    v->lpVtbl->GetFloatVector(v, got); printf("seen in the other: %g %g %g %g\n", got[0], got[1], got[2], got[3]);
    { ID3D10EffectTechnique *t = b->lpVtbl->GetTechniqueByIndex(b, 0); ID3D10EffectPass *ps = t->lpVtbl->GetPassByIndex(t, 0); P("Apply", ps->lpVtbl->Apply(ps, 0)); }
    ID3D10Device_ClearState(dev);
    a->lpVtbl->Release(a); b->lpVtbl->Release(b); p->lpVtbl->Release(p);
}

static void helpers(ID3D10Effect *fx)
{
    D3D10_STATE_BLOCK_MASK m, m2, m3;
    ID3D10StateBlock *sb = NULL;
    ID3D10EffectTechnique *t = fx->lpVtbl->GetTechniqueByName(fx, "Main");
    ID3D10EffectPass *p = t->lpVtbl->GetPassByIndex(t, 2);
    D3D10_EFFECT_SHADER_DESC s;
    ID3D10Blob *b = NULL;
    D3D10_VIEWPORT vp = {1, 2, 3, 4, 0, 1}, other = {5, 6, 7, 8, 0, 1};
    UINT n = 1, i;
    const BYTE *q;
    printf("--- helpers\n");
    P("sizeof mask", sizeof m);
    D3D10StateBlockMaskDisableAll(&m);
    P("EnableCapture", D3D10StateBlockMaskEnableCapture(&m, D3D10_DST_PS_SHADER_RESOURCES, 9, 3));
    P("EnableCapture, too many", D3D10StateBlockMaskEnableCapture(&m, D3D10_DST_PS_SAMPLERS, 15, 2));
    printf("  %d %d %d %d\n", !!D3D10StateBlockMaskGetSetting(&m, D3D10_DST_PS_SHADER_RESOURCES, 8), !!D3D10StateBlockMaskGetSetting(&m, D3D10_DST_PS_SHADER_RESOURCES, 9), m.PSShaderResources[1], m.PSShaderResources[0]);
    D3D10StateBlockMaskDisableAll(&m2); D3D10StateBlockMaskEnableCapture(&m2, D3D10_DST_PS_SHADER_RESOURCES, 11, 2);
    D3D10StateBlockMaskUnion(&m, &m2, &m3); printf("union %x", m3.PSShaderResources[1]);
    D3D10StateBlockMaskIntersect(&m, &m2, &m3); printf(", intersection %x", m3.PSShaderResources[1]);
    D3D10StateBlockMaskDifference(&m, &m2, &m3); printf(", difference %x\n", m3.PSShaderResources[1]);
    P("ComputeStateBlockMask", p->lpVtbl->ComputeStateBlockMask(p, &m));
    printf("  VS %d, GS %d, PS %d, textures %x, samplers %x, VS buffers %x, PS buffers %x, blend %d\n", !!m.VS, !!m.GS, !!m.PS, m.PSShaderResources[0], m.PSSamplers[0], m.VSConstantBuffers[0], m.PSConstantBuffers[0], !!m.OMBlendState);
    D3D10StateBlockMaskEnableAll(&m);
    P("D3D10CreateStateBlock", D3D10CreateStateBlock(dev, &m, &sb));
    ID3D10Device_RSSetViewports(dev, 1, &vp);
    ID3D10Device_IASetPrimitiveTopology(dev, D3D10_PRIMITIVE_TOPOLOGY_LINESTRIP);
    p->lpVtbl->Apply(p, 0);
    P("Capture", sb->lpVtbl->Capture(sb));
    ID3D10Device_ClearState(dev);
    ID3D10Device_RSSetViewports(dev, 1, &other);
    P("Apply", sb->lpVtbl->Apply(sb));
    ID3D10Device_RSGetViewports(dev, &n, &vp);
    { D3D10_PRIMITIVE_TOPOLOGY tp; ID3D10PixelShader *ps = NULL; ID3D10SamplerState *ss = NULL; ID3D10Device_IAGetPrimitiveTopology(dev, &tp); ID3D10Device_PSGetShader(dev, &ps); ID3D10Device_PSGetSamplers(dev, 0, 1, &ss);
      printf("  viewport %d %d %u %u, topology %d, pixel shader %s, sampler %s\n", vp.TopLeftX, vp.TopLeftY, vp.Width, vp.Height, tp, ps ? "back" : "missing", ss ? "back" : "missing");
      if (ps) ID3D10PixelShader_Release(ps);
      if (ss) ID3D10SamplerState_Release(ss); }
    sb->lpVtbl->Release(sb);
    ID3D10Device_ClearState(dev);
    code(p, 0, &s);
    P("D3D10GetInputSignatureBlob", D3D10GetInputSignatureBlob(s.pBytecode, s.BytecodeLength, &b));
    if (b) {
        q = b->lpVtbl->GetBufferPointer(b);
        printf("  %u bytes, checksum ", (UINT)b->lpVtbl->GetBufferSize(b));
        for (i = 4; i < 20; i++) printf("%02x", q[i]);
        printf("\n");
        b->lpVtbl->Release(b);
    }
    P("D3D10GetShaderDebugInfo", D3D10GetShaderDebugInfo(s.pBytecode, s.BytecodeLength, &b));
    printf("profiles: %s %s %s\n", D3D10GetVertexShaderProfile(dev), D3D10GetGeometryShaderProfile(dev), D3D10GetPixelShaderProfile(dev));
}

int main(int argc, char **argv)
{
    static const char *names[] = {"Colour", "Texture", "Two", "Blend", "Vars", "Shrink", "Mark", "Marked"};
    ID3D10Effect *fx = NULL;
    IUnknown *u = NULL;
    ID3D10Multithread *mt = NULL;
    unsigned char cut[4096];
    HRESULT r;
    int i, k, n, inked;

    setvbuf(stdout, NULL, _IONBF, 0);
    for (k = 0; k < 3; k++) for (i = 0; i < 256; i++) texels[k][i] = 0xff000000 | (i % 16 * 17) << (8 * k) | (i / 16 * 17) << (8 * ((k + 1) % 3)) | (((i ^ i / 16) & 4) ? 0x404040 : 0);
    r = D3D10CreateDevice(NULL, D3D10_DRIVER_TYPE_HARDWARE, NULL, 0, D3D10_SDK_VERSION, &dev);
    P("D3D10CreateDevice", r);
    if (FAILED(r)) return 1;
    P("wrong SDK version", D3D10CreateDevice(NULL, D3D10_DRIVER_TYPE_HARDWARE, NULL, 0, 5, NULL));
    P("ID3D10Multithread", ID3D10Device_QueryInterface(dev, &IID_ID3D10Multithread, (void **)&mt));
    if (mt) { printf("protected: %d\n", mt->lpVtbl->GetMultithreadProtected(mt)); mt->lpVtbl->Enter(mt); mt->lpVtbl->Leave(mt); mt->lpVtbl->Release(mt); }
    P("IDXGIDevice", ID3D10Device_QueryInterface(dev, &IID_IDXGIDevice, (void **)&u));
    if (u) {
        /* The way programs find the factory of the device they have. */
        IDXGIAdapter *ad = NULL;
        IDXGIFactory *fac = NULL;
        P("its adapter", IDXGIDevice_GetParent((IDXGIDevice *)u, &IID_IDXGIAdapter, (void **)&ad));
        if (ad) { P("the adapter's factory", IDXGIAdapter_GetParent(ad, &IID_IDXGIFactory, (void **)&fac)); IDXGIAdapter_Release(ad); }
        if (fac) IDXGIFactory_Release(fac); else bad++;
        IUnknown_Release(u);
    }

    memcpy(cut, fx1, sizeof cut);
    P("half an effect", D3D10CreateEffectFromMemory(cut, sizeof cut, 0, dev, NULL, &fx));
    P("D3D10CreateEffectFromMemory", r = D3D10CreateEffectFromMemory((void *)fx1, sizeof fx1, 0, dev, NULL, &fx));
    if (FAILED(r)) return 1;
    reflect(fx);
    values(fx);
    helpers(fx);
    pool();
    stream(fx);
    if (argc > 1 && !strcmp(argv[1], "text")) { printf("done\n"); return 0; }

    printf("--- drawn\n");
    r = D3D11CreateDevice(NULL, D3D_DRIVER_TYPE_HARDWARE, NULL, 0, NULL, 0, D3D11_SDK_VERSION, &dev11, NULL, &ctx);
    if (FAILED(r)) { P("D3D11CreateDevice", r); return 1; }
    draw10(fx, 8);
    draw11(fx, 8);
    for (k = 0; k < 8; k++) {
        for (i = n = inked = 0; i < N * N; i++) { n += img10[k][i] != img11[k][i]; inked += img10[k][i] != img10[k][0]; }
        printf("pass %s: %s, %s\n", names[k], n ? "DIFFERS" : "as Direct3D 11", inked > 300 ? "drawn" : "EMPTY");
        if (n) printf("  %d pixels\n", n);
        bad += n != 0 || inked <= 300;
        /* Mark is Shrink with a stencil write: only those two are alike. */
        for (i = 0; i < k; i++) if (!memcmp(img10[i], img10[k], sizeof img10[k]) != (i == 5 && k == 6)) { printf("  %s pass %s\n", k == 6 && i == 5 ? "not" : "the same as", names[i]); bad++; }
    }
    if (argc > 1) {
        FILE *f = fopen(argv[1], "wb");
        fprintf(f, "P6\n%d %d\n255\n", N * 8, N);
        for (i = 0; i < N; i++) for (k = 0; k < 8; k++) for (n = 0; n < N; n++) fwrite(&img10[k][i * N + n], 1, 3, f);
        fclose(f);
    }
    n = fx->lpVtbl->Release(fx); printf("effect's references left: %d\n", n);
    printf("%s\n", bad ? "FAILED" : "passed");
    return bad != 0;
}
