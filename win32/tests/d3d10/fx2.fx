// fx1.exe's shared variables: compiled as a pool, and (CHILD) as an effect
// that uses it.
shared cbuffer Common { float4 colour = {1, 0, 0, 1}; };
shared Texture2D picture;
float own = 0.5;
float4 vs(float3 p : POSITION) : SV_Position { return float4(p, 1); }
float4 ps(float4 p : SV_Position) : SV_Target { return colour * own; }
#ifndef POOL
technique10 T { pass P { SetVertexShader(CompileShader(vs_4_0, vs())); SetGeometryShader(NULL); SetPixelShader(CompileShader(ps_4_0, ps())); } }
#endif
