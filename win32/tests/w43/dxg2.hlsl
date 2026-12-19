// dxg2's shaders, compiled by fxc into build/dxg2_*.h.

cbuffer Colour : register(b0)
{
    float4 colour;
};

float4 vs40_main(float2 pos : POSITION) : SV_Position
{
    return float4(pos, 0.5, 1);
}

float4 ps40_main() : SV_Target
{
    return colour;
}
