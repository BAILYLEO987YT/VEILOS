// fx1.exe's effect (fx_4_0): variables of every kind, states, passes.
cbuffer PerObject : register(b2)
{
    float4x4 world;
    row_major float4x4 view;
    float4 tint <string UIName = "Tint"; float UIMin = 0.5; int4 q = {1, 2, 3, 4};> = {1, 0.5, 0.25, 1};
    float3 lights[3];
    bool swap = true;
    int count = 7;
    float3x2 small[2];
    struct { float a; float2 b : FOO; } nested[2];
};
float gain = 2;
Texture2D tex : DIFFUSE;
Texture2D pair[2];
SamplerState smooth { Filter = MIN_MAG_MIP_LINEAR; AddressU = Wrap; AddressV = Mirror; };
SamplerState sharp { Filter = MIN_MAG_MIP_POINT; BorderColor = float4(1, 0, 0.5, 1); AddressU = Border; };
SamplerState plain {};
BlendState over { BlendEnable[0] = TRUE; SrcBlend = SRC_ALPHA; DestBlend = INV_SRC_ALPHA; RenderTargetWriteMask[1] = 7; };
BlendState off { BlendEnable[0] = FALSE; };
DepthStencilState nodepth { DepthEnable = FALSE; StencilReadMask = 3; BackFaceStencilFunc = LESS; };
DepthStencilState mark { DepthEnable = FALSE; StencilEnable = TRUE; FrontFaceStencilPass = REPLACE; };
DepthStencilState marked { DepthEnable = FALSE; StencilEnable = TRUE; FrontFaceStencilFunc = EQUAL; };
RasterizerState solid[2] { { CullMode = NONE; }, { FillMode = WIREFRAME; CullMode = NONE; DepthBias = -3; } };
RenderTargetView target;
DepthStencilView depth;
#ifndef NOTE
string note = "hello";
#endif

struct V { float4 p : SV_Position; float4 c : COLOR; float2 t : TEXCOORD0; };

V vs(float3 p : POSITION, float4 c : COLOR, float2 t : TEXCOORD0)
{
    V o;
    o.p = mul(mul(float4(p, 1), world), view);
    o.c = c;
    o.t = t;
    return o;
}
float4 ps_colour(V v) : SV_Target { return v.c * tint; }
float4 ps_tex(V v) : SV_Target { return tex.Sample(smooth, v.t * 2) * tint * gain; }
float4 ps_two(V v) : SV_Target { return (v.t.x < 0.5 ? pair[0].Sample(sharp, v.t) : pair[1].Sample(sharp, v.t)) * float4(lights[1], 1); }
float4 ps_vars(V v) : SV_Target
{
    float4 c = float4(count / 10.0, small[1]._m21, nested[1].b.y, 0.5);
    return swap ? c.bgra : c;
}
[maxvertexcount(3)] void gs(triangle V i[3], inout TriangleStream<V> o)
{
    for (int k = 0; k < 3; k++) { V v = i[k]; v.p.xy *= 0.5; o.Append(v); }
}
VertexShader shared_vs[2] = { NULL, CompileShader(vs_4_0, vs()) };
GeometryShader streamer = ConstructGSWithSO(CompileShader(vs_4_0, vs()), "SV_Position.xyzw; COLOR.xy; TEXCOORD0.xy");

technique10 Main < int order = 3; >
{
    pass Colour < string what = "plain"; >
    {
        SetVertexShader(CompileShader(vs_4_0, vs())); SetGeometryShader(NULL); SetPixelShader(CompileShader(ps_4_0, ps_colour()));
        SetBlendState(off, float4(0, 0, 0, 0), 0xffffffff); SetDepthStencilState(nodepth, 0); SetRasterizerState(solid[0]);
    }
    pass Texture { SetVertexShader(shared_vs[1]); SetGeometryShader(NULL); SetPixelShader(CompileShader(ps_4_0, ps_tex())); }
    pass Two { SetVertexShader(shared_vs[1]); SetGeometryShader(NULL); SetPixelShader(CompileShader(ps_4_0, ps_two())); }
    pass Blend
    {
        SetVertexShader(shared_vs[1]); SetGeometryShader(NULL); SetPixelShader(CompileShader(ps_4_0, ps_colour()));
        SetBlendState(over, float4(0, 0.5, 0, 1), 0xffffffff);
    }
    pass Vars { SetVertexShader(shared_vs[1]); SetGeometryShader(NULL); SetPixelShader(CompileShader(ps_4_0, ps_vars())); SetBlendState(off, float4(0, 0, 0, 0), 0xffffffff); }
    pass Shrink { SetVertexShader(shared_vs[1]); SetGeometryShader(CompileShader(gs_4_0, gs())); SetPixelShader(CompileShader(ps_4_0, ps_colour())); }
    pass Mark { SetVertexShader(shared_vs[1]); SetGeometryShader(CompileShader(gs_4_0, gs())); SetPixelShader(CompileShader(ps_4_0, ps_colour())); SetDepthStencilState(mark, 5); }
    pass Marked { SetVertexShader(shared_vs[1]); SetGeometryShader(NULL); SetPixelShader(CompileShader(ps_4_0, ps_tex())); SetDepthStencilState(marked, 5); }
}
technique10 Other
{
    pass
    {
        SetVertexShader(shared_vs[1]); SetGeometryShader(streamer); SetPixelShader(NULL);
#ifndef NOTE
        OMSetRenderTargets(target, depth);
#endif
    }
}
