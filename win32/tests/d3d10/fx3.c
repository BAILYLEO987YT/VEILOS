/* fx3.exe: how ID3D10EffectVariable's numbers are kept and turned into each
 * other (fx3.fx): defaults, BOOLs, arrays, matrices. What it prints is what
 * Wine 9.0's d3d10.dll prints, to the letter (expected/fx3.out). */
#define COBJMACROS
#define INITGUID
#include <windows.h>
#include <d3d10.h>
#include <d3d10effect.h>
#include <stddef.h>
#include <stdio.h>

#include "build/fx3.h"

#define C(o, m, ...) (o)->lpVtbl->m(o, ##__VA_ARGS__)
static ID3D10Effect *fx;

static void all(const float *f, int n)
{
    while (n--) printf(" %g", *f++);
    printf("\n");
}

static void scalar(const char *name, const char *what)
{
    ID3D10EffectVariable *v = C(fx, GetVariableByName, name);
    ID3D10EffectScalarVariable *s = C(v, AsScalar);
    float f = 77, fa = 77;
    int i = 77;
    BOOL b = 77, ba = 77;
    UINT raw = 77;
    C(s, GetFloat, &f); C(s, GetInt, &i); C(s, GetBool, &b); C(v, GetRawValue, &raw, 0, 4);
    C(s, GetFloatArray, &fa, 0, 1); C(s, GetBoolArray, &ba, 0, 1);
    printf("%s %s: float %g %g, int %d, bool %d %d, raw %x\n", name, what, f, fa, i, b, ba, raw);
}

static void vector(const char *name, const char *what)
{
    ID3D10EffectVariable *v = C(fx, GetVariableByName, name);
    ID3D10EffectVectorVariable *s = C(v, AsVector);
    float f[4] = {77, 77, 77, 77};
    int i[4] = {77, 77, 77, 77};
    BOOL b[4] = {77, 77, 77, 77};
    UINT raw[2] = {0};
    C(s, GetFloatVector, f); C(s, GetIntVector, i); C(s, GetBoolVector, b); C(v, GetRawValue, raw, 0, 8);
    printf("%s %s: float %g %g %g %g, int %d %d %d %d, bool %d %d %d %d, raw %x %x\n", name, what, f[0], f[1], f[2], f[3],
        i[0], i[1], i[2], i[3], b[0], b[1], b[2], b[3], raw[0], raw[1]);
}

/* A state's description, a DWORD at a time (floats show as their bits). */
static void state(const char *name, int kind)
{
    ID3D10EffectVariable *v = C(fx, GetVariableByName, name);
    union { D3D10_BLEND_DESC b; D3D10_DEPTH_STENCIL_DESC d; D3D10_RASTERIZER_DESC r; D3D10_SAMPLER_DESC s; UINT w[32]; } u;
    static const int size[] = {sizeof(D3D10_BLEND_DESC), sizeof(D3D10_DEPTH_STENCIL_DESC), sizeof(D3D10_RASTERIZER_DESC), sizeof(D3D10_SAMPLER_DESC)};
    HRESULT r;
    int i;
    memset(&u, 0, sizeof u);
    switch (kind) {
    case 0: r = C(C(v, AsBlend), GetBackingStore, 0, &u.b); break;
    case 1: r = C(C(v, AsDepthStencil), GetBackingStore, 0, &u.d); break;
    case 2: r = C(C(v, AsRasterizer), GetBackingStore, 0, &u.r); break;
    default: r = C(C(v, AsSampler), GetBackingStore, 0, &u.s); break;
    }
    printf("%s 0x%lx:", name, (unsigned long)r);
    if (kind == 1) printf(" %d %d %d, %d %x %x,", u.d.DepthEnable, u.d.DepthWriteMask, u.d.DepthFunc, u.d.StencilEnable, u.d.StencilReadMask, u.d.StencilWriteMask);
    for (i = kind == 1 ? offsetof(D3D10_DEPTH_STENCIL_DESC, FrontFace) / 4 : 0; i < size[kind] / 4; i++) printf(" %x", u.w[i]);
    printf("\n");
}

int main(void)
{
    static const char *scalars[] = {"f", "i", "b", "u"}, *vectors[] = {"fv", "iv", "bv"}, *matrices[] = {"m", "r"};
    ID3D10Device *dev = NULL;
    ID3D10EffectVariable *v;
    ID3D10EffectVectorVariable *vec;
    float x[32], y[32];
    HRESULT r;
    int k, j;

    setvbuf(stdout, NULL, _IONBF, 0);
    r = D3D10CreateDevice(NULL, D3D10_DRIVER_TYPE_HARDWARE, NULL, 0, D3D10_SDK_VERSION, &dev);
    if (SUCCEEDED(r)) r = D3D10CreateEffectFromMemory((void *)fx3, sizeof fx3, 0, dev, NULL, &fx);
    if (FAILED(r)) { printf("no effect: 0x%lx\n", (unsigned long)r); return 1; }

    for (k = 0; k < 4; k++) {
        ID3D10EffectScalarVariable *s = C(C(fx, GetVariableByName, scalars[k]), AsScalar);
        BOOL three = 3;
        scalar(scalars[k], "default");
        C(s, SetFloat, -2.7f); scalar(scalars[k], "= -2.7");
        C(s, SetInt, -5); scalar(scalars[k], "= -5");
        C(s, SetBool, TRUE); scalar(scalars[k], "= TRUE");
        C(s, SetBool, 2); scalar(scalars[k], "= BOOL 2");
        C(s, SetBoolArray, &three, 0, 1); scalar(scalars[k], "= BOOLs 3");
    }
    for (k = 0; k < 3; k++) {
        float f[4] = {-2.7f, 3.5f, 0, 1};
        int i[4] = {-5, 6, 0, 1};
        BOOL b[4] = {1, 2, 0, 1};
        vec = C(C(fx, GetVariableByName, vectors[k]), AsVector);
        vector(vectors[k], "default");
        C(vec, SetFloatVector, f); vector(vectors[k], "= floats");
        C(vec, SetIntVector, i); vector(vectors[k], "= ints");
        C(vec, SetBoolVector, b); vector(vectors[k], "= BOOLs");
    }

    /* A float3 array: the program's has no gaps, the buffer's has. */
    v = C(fx, GetVariableByName, "fv"); vec = C(v, AsVector);
    for (k = 0; k < 16; k++) { x[k] = k + 1; y[k] = 77; }
    printf("fv array: 0x%lx", (unsigned long)C(vec, SetFloatVectorArray, x, 0, 3));
    C(v, GetRawValue, y, 0, 44); all(y, 11);
    for (k = 0; k < 16; k++) y[k] = 77;
    printf("back: 0x%lx", (unsigned long)C(vec, GetFloatVectorArray, y, 0, 3)); all(y, 16);
    for (k = 0; k < 16; k++) y[k] = 77;
    printf("past the end: 0x%lx 0x%lx 0x%lx", (unsigned long)C(vec, SetFloatVectorArray, x, 2, 3),
        (unsigned long)C(vec, GetFloatVectorArray, y, 1, 3), (unsigned long)C(vec, SetFloatVectorArray, x, 3, 1));
    all(y, 16);

    for (j = 0; j < 2; j++) {
        D3D10_EFFECT_TYPE_DESC t;
        ID3D10EffectType *ty;
        ID3D10EffectMatrixVariable *m;
        v = C(fx, GetVariableByName, matrices[j]); m = C(v, AsMatrix);
        for (k = 0; k < 32; k++) x[k] = y[k] = 77;
        C(m, GetMatrix, x); printf("%s:", matrices[j]); all(x, 16);
        C(m, GetMatrixTranspose, y); printf("transposed:"); all(y, 16);
        for (k = 0; k < 32; k++) x[k] = 77;
        if (!j) { C(m, GetMatrixArray, x, 0, 2); printf("both:"); all(x, 32); }
        ty = C(v, GetType); C(ty, GetDesc, &t);
        C(v, GetRawValue, x, 0, t.UnpackedSize); printf("raw:"); all(x, t.UnpackedSize / 4);
    }
    C(C(C(fx, GetVariableByName, "s"), AsScalar), GetFloatArray, x, 0, 3); printf("s:"); all(x, 3);
    v = C(fx, GetVariableByName, "n"); C(v, GetRawValue, x, 0, 32); printf("n:"); all(x, 8);
    state("blend", 0); state("add", 0); state("depth", 1); state("raster", 2); state("sampler0", 3);
    printf("done\n");
    return 0;
}
