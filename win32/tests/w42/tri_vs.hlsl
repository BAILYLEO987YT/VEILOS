// kmt2's triangle (R2): the upper-left half of the render target, made
// from the vertex number alone (no vertex buffer): (-1,1), (1,1), (-1,-1).
float4 main(uint id : SV_VertexID) : SV_Position
{
    return float4(id == 1 ? 1.0 : -1.0, id == 2 ? -1.0 : 1.0, 0.0, 1.0);
}
