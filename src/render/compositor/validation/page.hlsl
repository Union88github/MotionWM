// Writes the cells of a `PageMap`. See the `page` module.

Texture2D<float4> SrcTex : register(t0);
RWStructuredBuffer<uint> OutCells : register(u0);

cbuffer Params : register(b0) {
    uint Cell;
    uint Cols;
    uint Rows;
    float ScRgbScale;
    // Where the first row starts, and the first cell in the buffer.
    uint Top;
    uint Base;
    // Neighbors that differ by more than this belong to something.
    int Step;
    // Always 4. A graphics driver unrolls a loop if it knows the length, and never gives back
    // the memory that this takes.
    uint Four;
};

int Luma(uint2 at) {
    float3 c = SrcTex.Load(int3(at, 0)).rgb;
    if (ScRgbScale > 0.0) {
        float3 l = saturate(c * ScRgbScale);
        c = l <= 0.0031308 ? 12.92 * l : 1.055 * pow(l, 1.0 / 2.4) - 0.055;
    }
    uint3 v = (uint3)round(saturate(c) * 255.0);
    return (int)((v.r * 77 + v.g * 150 + v.b * 29) >> 8);
}

// The four samples in a row of the cell that starts at `left`.
int4 Lumas(uint left, uint y) {
    int4 v = 0;
    [loop]
    for (uint i = 0; i < Four; ++i)
        v = int4(v.yzw, Luma(uint2(left + (i * 2 + 1) * Cell / 8, y)));
    return v;
}

int Least(int4 v) { return min(min(v.x, v.y), min(v.z, v.w)); }
int Most(int4 v) { return max(max(v.x, v.y), max(v.z, v.w)); }
int Spread(int4 v) { return Most(v) - Least(v); }

// The rows from the top edge: the mean and the range of 16 samples, and where the cell stops
// looking like the pixels next to it, from both sides.
[numthreads(8, 8, 1)]
void FromTop(uint3 tid : SV_DispatchThreadID) {
    if (tid.x >= Cols || tid.y >= Rows) return;
    uint2 corner = tid.xy * Cell + uint2(0, Top);
    int sum = 0, lo = 255, hi = 0;
    // 15 and 0 stand for nowhere.
    int first = 15, last = 0;
    // The window has a border.
    int from = corner.x == 0 ? 3 : 0;
    [loop]
    for (uint row = 0; row < Four; ++row) {
        uint y = corner.y + (row * 2 + 1) * Cell / 8;
        int4 lumas = Lumas(corner.x, y);
        sum += lumas.x + lumas.y + lumas.z + lumas.w;
        lo = min(lo, Least(lumas));
        hi = max(hi, Most(lumas));
        int before = Luma(uint2(max(corner.x + from * Cell / 16, 1) - 1, y));
        int after = Luma(uint2(corner.x + Cell, y));
        // The first and the last pixel have to be among them, or an edge gets lost.
        [loop]
        for (int part = from; part <= 16; ++part) {
            int luma = Luma(uint2(corner.x + min(part * Cell / 16, Cell - 1), y));
            if (abs(luma - before) > Step) first = min(first, min(part, 14));
            if (abs(luma - after) > Step) last = max(last, clamp(part, 1, 15));
        }
    }
    OutCells[Base + tid.y * Cols + tid.x] =
        (sum / 16) | (lo << 8) | (hi << 16) | (first << 24) | (last << 28);
}

// The rows from the lower edge: the mean and the range of all lines of pixels, and the first
// line that differs all along from the one above it, with plain space on one side, like the
// edge of a box. A thin line is more than that. The highest bit says that it is only the lower
// end of a line, because something hides where that begins.
[numthreads(8, 8, 1)]
void FromBelow(uint3 tid : SV_DispatchThreadID) {
    if (tid.x >= Cols || tid.y >= Rows) return;
    uint2 corner = tid.xy * Cell + uint2(0, Top);
    int4 sums = 0, lows = 255, highs = 0, before = 0;
    uint edge = 0, last = 0, at = 0;
    int lastWay = 0;
    bool isLine = false, isBusy = false;
    // Line 0 is the one above the cell.
    [loop]
    for (uint i = 0; i <= Cell; ++i) {
        int4 here = Lumas(corner.x, max(corner.y + i, 1) - 1);
        if (i > 0) {
            sums += here;
            lows = min(lows, here);
            highs = max(highs, here);
            int4 by = here - before;
            if (!isLine && all(abs(by) > Step) && min(Spread(before), Spread(here)) <= Step) {
                int way = all(by > 0) ? 1 : all(by < 0) ? -1 : 0;
                bool isBack = last > 0 && way != 0 && way != lastWay;
                isLine = isBack && i - at <= Cell / 8;
                uint value = i + (isBusy && Spread(before) <= Step ? 128 : 0);
                if (isLine) edge = last;
                else if (edge == 0) edge = value;
                // A smooth edge takes two rows.
                if (last == 0 || isBack || i > at + 1) last = value;
                at = i;
                lastWay = way;
            }
            isBusy = any(abs(by) > Step);
        }
        before = here;
    }
    uint mean = (uint)(sums.x + sums.y + sums.z + sums.w) / (Cell * 4);
    OutCells[Base + tid.y * Cols + tid.x] =
        mean | (Least(lows) << 8) | (Most(highs) << 16) | (edge << 24);
}
