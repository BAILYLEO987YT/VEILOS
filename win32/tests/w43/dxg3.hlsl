// dxg3's shaders, compiled by fxc into build/dxg3_*.h.

float4 vs50_main(float2 pos : POSITION) : SV_Position
{
    return float4(pos, 0.5, 1);
}

// Counts its pixels in a raw buffer, and draws too.
RWByteAddressBuffer counter : register(u1);
float4 ps50_count() : SV_Target
{
    uint old;
    counter.InterlockedAdd(4, 1, old);
    return float4(0, 1, 0, 1);
}

// Writes a texture where it runs; no render target.
RWTexture2D<uint> image : register(u1);
void ps50_image(float4 at : SV_Position)
{
    uint2 p = uint2(at.xy);
    image[p] = p.x | p.y << 8 | 0x50000;
}

// Reads that texture.
Texture2D<uint> picture : register(t0);
float4 ps50_read(float4 at : SV_Position) : SV_Target
{
    uint2 p = uint2(at.xy);
    return picture[p] == (p.x | p.y << 8 | 0x50000) ? float4(0, 0, 1, 1) : float4(1, 0, 0, 1);
}

// One mip level made from another.
void ps50_mip(float4 at : SV_Position)
{
    uint2 p = uint2(at.xy);
    image[p] = picture.Load(uint3(p * 2, 0)) + 1;
}

AppendStructuredBuffer<uint> list : register(u1);
float4 ps50_append(float4 at : SV_Position) : SV_Target
{
    list.Append(uint(at.x));
    return float4(1, 1, 0, 1);
}

AppendStructuredBuffer<uint> cslist : register(u0);
[numthreads(64, 1, 1)]
void cs50_append(uint i : SV_DispatchThreadID)
{
    cslist.Append(i);
}

// The same two steps in compute shaders, with other values.
RWTexture2D<uint> csimage : register(u0);
[numthreads(8, 8, 1)]
void cs50_fill(uint2 p : SV_DispatchThreadID)
{
    csimage[p] = p.x | p.y << 8 | 0x70000;
}

[numthreads(8, 8, 1)]
void cs50_mip(uint2 p : SV_DispatchThreadID)
{
    csimage[p] = picture.Load(uint3(p * 2, 0)) + 1;
}
