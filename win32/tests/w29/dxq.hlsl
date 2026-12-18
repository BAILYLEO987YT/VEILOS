// dxq's shaders: dx2's panel 2 (a mipmapped texture on a quad in
// perspective) and what it's made of, compiled by fxc into build/dxq_*.h.

cbuffer Xf : register(b0)
{
    float4x4 m;
};

struct VIn
{
    float3 pos : POSITION;
    float4 col : COLOR;
    float2 uv : TEXCOORD0;
};

struct VOut
{
    float4 pos : SV_Position;
    float4 col : COLOR;
    float2 uv : TEXCOORD0;
};

VOut vs40_main(VIn i)
{
    VOut o;
    o.pos = mul(float4(i.pos, 1), m);
    o.col = i.col;
    o.uv = i.uv;
    return o;
}

Texture2D t0 : register(t0);
SamplerState s0 : register(s0);

float4 ps40_tex(VOut i) : SV_Target
{
    return t0.Sample(s0, i.uv) * i.col;
}

// The mip level the sampler would use, as grey (level 6 is white).
float4 ps41_lod(VOut i) : SV_Target
{
    float l = t0.CalculateLevelOfDetailUnclamped(s0, i.uv);
    return float4(l / 6, l / 6, l / 6, 1);
}

// The texture coordinates' screen derivatives (x, then y).
float4 ps40_ddx(VOut i) : SV_Target
{
    return float4(abs(ddx(i.uv)) * 2, 0, 1);
}

float4 ps40_ddy(VOut i) : SV_Target
{
    return float4(abs(ddy(i.uv)) * 2, 0, 1);
}

// The coordinates themselves (their fractions).
float4 ps40_uv(VOut i) : SV_Target
{
    return float4(frac(i.uv), 0, 1);
}
