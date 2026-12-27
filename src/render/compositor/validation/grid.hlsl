// Summarizes the picture of a window in tiles, and the strips at its new edges. `TileCell`
// in mod.rs unpacks a cell, and zones.rs says where the strips are.

Texture2D<float4> SrcTex : register(t0);

struct TileCell {
    uint w0;
    uint w1;
    uint w2;
    uint w3;
};

RWStructuredBuffer<TileCell> OutCells : register(u0);

struct Zone {
    // Left, top, width and height. A zone that is not there has no size.
    uint4 Area;
    // The first and the last column and row that a sample can have.
    uint4 Within;
};

cbuffer Params : register(b0) {
    // The whole picture, and the strips. Every other one is at the right.
    Zone Zones[23];
    float ScRgbScale;
    // The samples in a row of a cell, always SIDE. A graphics driver unrolls a loop if it knows
    // the length, and never gives back the memory that this takes. That was 40 MB.
    uint Side;
    uint2 Pad;
};

static const uint SIDE = 6;

// A color with 8 bits per channel. An HDR picture can have more light than white has.
uint4 Color(uint2 at, out bool isBeyondSdr) {
    float4 c = SrcTex.Load(int3(at, 0));
    isBeyondSdr = false;
    if (ScRgbScale > 0.0) {
        float3 light = c.rgb * ScRgbScale;
        isBeyondSdr = any(light > 1.02) || any(light < -0.01);
        light = saturate(light);
        c.rgb = light <= 0.0031308 ? 12.92 * light : 1.055 * pow(light, 1.0 / 2.4) - 0.055;
    }
    return (uint4)round(saturate(c) * 255.0);
}

bool IsEdge(uint3 a, uint3 b) {
    uint3 by = max(a, b) - min(a, b);
    return max(by.r, max(by.g, by.b)) >= 10;
}

// Sample number `i` in the middle of its share of the cell.
uint2 Place(uint2 i, uint2 from, uint2 to, uint4 within) {
    uint2 at = from + (to > from ? (i * 2 + 1) * (to - from) / (SIDE * 2) : 0);
    return clamp(at, within.xz, within.yw);
}

[numthreads(16, 2, 1)]
void CSMain(uint3 tid : SV_DispatchThreadID) {
    // 16 rows of tiles, and then a row for each strip, whose cells lie next to or below each other.
    bool isStrip = tid.y >= 16;
    bool isRight = isStrip && (tid.y & 1) == 0;
    uint index = tid.y * 16 + tid.x;
    Zone zone = Zones[isStrip ? tid.y - 15 : 0];
    if (zone.Area.z == 0) {
        OutCells[index] = (TileCell)0;
        return;
    }
    uint2 cell = isRight ? uint2(0, tid.x) : isStrip ? uint2(tid.x, 0) : tid.xy;
    uint2 shift = isRight ? uint2(0, 4) : isStrip ? uint2(4, 0) : 4;
    uint2 from = zone.Area.xy + (cell * zone.Area.zw >> shift);
    uint2 to = zone.Area.xy + ((cell + 1) * zone.Area.zw >> shift);

    uint visible = 0, colored = 0, edges = 0, beyondSdr = 0;
    uint4 sum = 0;
    uint3 low = 255, high = 0;
    uint darkest = 255, lightest = 0;
    [loop]
    for (uint row = 0; row < Side; ++row) {
        uint3 left = 0;
        [loop]
        for (uint column = 0; column < Side; ++column) {
            bool isBeyondSdr, isIgnored;
            uint2 at = Place(uint2(column, row), from, to, zone.Within);
            uint4 c = Color(at, isBeyondSdr);
            beyondSdr += isBeyondSdr;
            sum.a += c.a;
            if (c.a > 0) {
                visible++;
                colored += any(c.rgb != 0);
                sum.rgb += c.rgb;
                low = min(low, c.rgb);
                high = max(high, c.rgb);
                uint luma = (c.r * 77 + c.g * 150 + c.b * 29) >> 8;
                darkest = min(darkest, luma);
                lightest = max(lightest, luma);
            }
            if (column > 0) edges += IsEdge(c.rgb, left);
            left = c.rgb;
            if (row > 0) {
                at = Place(uint2(column, row - 1), from, to, zone.Within);
                edges += IsEdge(c.rgb, Color(at, isIgnored).rgb);
            }
        }
    }

    uint3 mean = visible > 0 ? sum.rgb / max(visible, 1) : 0;
    uint3 range = visible > 0 ? high - low : 0;
    uint spread = max(range.r, max(range.g, range.b));
    uint chroma = max(mean.r, max(mean.g, mean.b)) - min(mean.r, min(mean.g, mean.b));
    TileCell result;
    result.w0 = visible | (colored << 16);
    result.w1 = edges | (spread << 16);
    result.w2 = mean.b | (mean.g << 8) | (mean.r << 16) | ((sum.a / (SIDE * SIDE)) << 24);
    result.w3 = darkest | (lightest << 8) | (chroma << 16) | (beyondSdr << 24);
    OutCells[index] = result;
}
