// Draws the capture of an opaque window as a solid 8-bit picture. See solid.rs.

Texture2D<float4> Src : register(t0);

cbuffer Params : register(b0) {
    // The color of the page, in the kind of numbers that the capture has.
    float3 Page;
    // Half floats times this are light from 0 to 1. A capture with 8 bits has none.
    float Scale;
    int2 Size;
    // Holds a round corner. Two thirds of it are the radius.
    int Corner;
    int Border;
};

float4 VSMain(uint id : SV_VertexID) : SV_Position {
    return float4(id == 1 ? 3.0 : -1.0, id == 2 ? -3.0 : 1.0, 0.0, 1.0);
}

// Whether a pixel shows the border of the window where that goes around a round corner. In a
// larger tile, it would be a small bow in the middle of the page.
bool IsBow(int2 px) {
    float radius = Corner / 1.5;
    float2 toCenter = radius - 0.5 - min(px, Size - 1 - px);
    if (min(toCenter.x, toCenter.y) < 0.0 || length(toCenter) < radius - Border - 1.0) {
        return false;
    }
    int2 corner = px * 2 < Size ? 0 : Size - 1;
    return Src.Load(int3(corner, 0)).a < 1.0;
}

float4 PSMain(float4 at : SV_Position) : SV_Target {
    int2 px = int2(at.xy);
    float4 c = Src.Load(int3(px, 0));
    if (IsBow(px)) c = 0.0;
    if (c.a < 1.0) {
        px.x = clamp(px.x, Corner, Size.x - 1 - Corner);
        float4 beside = Src.Load(int3(px, 0));
        c.rgb += (1.0 - c.a) * (beside.rgb + (1.0 - beside.a) * Page);
    }
    float3 s = saturate(c.rgb);
    if (Scale > 0.0) {
        float3 l = saturate(c.rgb * Scale);
        s = l <= 0.0031308 ? 12.92 * l : 1.055 * pow(l, 1.0 / 2.4) - 0.055;
    }
    return float4(floor(s * 255.0 + 0.5) / 255.0, 1.0);
}
