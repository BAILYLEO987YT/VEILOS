// fx3.exe's variables: every kind of number, each with a default value.
cbuffer All
{
    float f = 2;
    int i = 3;
    bool b = 1;
    uint u = 3000000000;
    float3 fv[3] = {{1, 2, 3}, {4, 5, 6}, {7, 8, 9}};
    int2 iv = {7, 8};
    bool2 bv = {1, 0};
    float2x3 m[2] = {1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12};
    row_major float2x3 r = {1, 2, 3, 4, 5, 6};
    float s[3] = {1, 2, 3};
    struct { float x; float3 y; } n[2] = {1, 2, 3, 4, 5, 6, 7, 8};
};
// Nothing said: the defaults.
BlendState blend {};
DepthStencilState depth {};
RasterizerState raster {};
SamplerState sampler0 {};
// The colours' blending set, the alphas' not.
BlendState add { BlendEnable[0] = TRUE; SrcBlend = ONE; DestBlend = ONE; BlendOp = SUBTRACT; };
technique10 T { pass P { SetVertexShader(NULL); } }
